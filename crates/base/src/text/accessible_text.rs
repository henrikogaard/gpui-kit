//! A document's text as a screen reader reads it: every line once, in the order it is
//! drawn, with the marks of its lists and what its plugins draw.
//!
//! [`TextViewState::rendered_text`](super::TextViewState::rendered_text) is another text: it
//! has only what a selection or a search can take, and no line for an image or an empty cell.
use std::sync::{Arc, OnceLock};

use gpui::{App, SharedString};

use super::{
    MarkdownExtensions, MarkdownNode, format,
    node::{BlockNode, NodeContext, Paragraph},
    utils::list_item_prefix,
};

/// The text of `blocks`, and whether a plugin gave some of it, which may be another the next
/// time.
pub(super) fn accessible_text(
    blocks: &[BlockNode],
    extensions: &MarkdownExtensions,
    cx: &App,
) -> (String, bool) {
    let mut reader = Reader {
        extensions,
        cx,
        text: String::new(),
        asked_plugin: false,
    };
    reader.blocks(blocks, 0);
    // A line break at the end would be one more line, with nothing on it.
    let end = reader.text.trim_end_matches(['\n', '\r']).len();
    reader.text.truncate(end);
    (reader.text, reader.asked_plugin)
}

struct Reader<'a> {
    extensions: &'a MarkdownExtensions,
    cx: &'a App,
    text: String,
    asked_plugin: bool,
}

impl Reader<'_> {
    fn blocks(&mut self, blocks: &[BlockNode], depth: usize) {
        for block in blocks {
            self.block(block, depth);
        }
    }

    /// `depth` is how many lists the block is in, which their marks depend on.
    fn block(&mut self, block: &BlockNode, depth: usize) {
        match block {
            BlockNode::Root { children, .. }
            | BlockNode::Blockquote { children, .. }
            | BlockNode::Surface { children, .. }
            | BlockNode::ListItem { children, .. } => self.blocks(children, depth),
            BlockNode::Paragraph(paragraph)
            | BlockNode::Heading {
                children: paragraph,
                ..
            } => {
                let text = self.paragraph(paragraph);
                self.lines(&text);
            }
            BlockNode::List {
                children,
                ordered,
                start,
                ..
            } => {
                let items = children.iter().filter(|child| child.is_list_item());
                for (ix, item) in items.enumerate() {
                    match item {
                        BlockNode::ListItem {
                            checked: Some(checked),
                            ..
                        } => self.text.push_str(if *checked { "☑ " } else { "☐ " }),
                        _ => self
                            .text
                            .push_str(&list_item_prefix(ix, *start, *ordered, depth)),
                    }
                    self.block(item, depth + 1);
                    // An item with nothing in it is still drawn with its mark.
                    if !self.text.ends_with('\n') {
                        self.text.push('\n');
                    }
                }
            }
            BlockNode::CodeBlock(code_block) => self.lines(&code_block.text()),
            BlockNode::Custom { node, .. } => {
                let text = self.custom(node);
                self.lines(&text);
            }
            // Cell by cell, and an empty one keeps its place in the row.
            BlockNode::Table(table) => {
                for cell in table.children.iter().flat_map(|row| &row.children) {
                    let text = self.paragraph(&cell.children);
                    self.text.push_str(text.trim_end());
                    self.text.push('\n');
                }
            }
            BlockNode::Break { .. }
            | BlockNode::HorizontalRule { .. }
            | BlockNode::Definition { .. }
            | BlockNode::Unknown => {}
        }
    }

    fn lines(&mut self, text: &str) {
        let text = text.trim_end_matches(['\n', '\r']);
        if !text.is_empty() {
            self.text.push_str(text);
            self.text.push('\n');
        }
    }

    fn paragraph(&mut self, paragraph: &Paragraph) -> String {
        let mut text = String::new();
        for child in paragraph.children() {
            if let Some(node) = child.as_custom() {
                text.push_str(&self.custom(node));
            } else if let Some(image) = child.as_image() {
                let alt = image.alt.clone().filter(|alt| !alt.is_empty());
                text.push_str(&alt.or(image.title.clone()).unwrap_or_default());
            } else {
                text.push_str(child.text());
            }
        }
        text
    }

    fn custom(&mut self, node: &MarkdownNode) -> SharedString {
        match self.extensions.accessible_text(node, self.cx) {
            Some(text) => {
                self.asked_plugin = true;
                text
            }
            None => node.shared_accessibility_name(),
        }
    }
}

/// Markdown that a plugin draws in a view of its own, read as text for
/// [`MarkdownPlugin::accessible_text`](super::MarkdownPlugin::accessible_text).
///
/// Keep it in the data of the node beside the Markdown. The Markdown is parsed when it is first
/// read, and not again.
#[derive(Clone, Debug, Default)]
pub struct NestedMarkdown(OnceLock<Nested>);

#[derive(Clone, Debug)]
enum Nested {
    Text(SharedString),
    /// Has parts that its plugins read, so it is put together each time.
    Blocks(Arc<Vec<BlockNode>>),
}

impl NestedMarkdown {
    /// The text of `source`, which has to be the same each time.
    pub fn read(&self, source: &str, extensions: &MarkdownExtensions, cx: &App) -> SharedString {
        let nested = self.0.get_or_init(|| {
            let mut node_cx = NodeContext {
                markdown_extensions: Arc::new(extensions.clone()),
                ..NodeContext::default()
            };
            let Ok(document) = format::markdown::parse(source, &mut node_cx) else {
                return Nested::Text(source.to_owned().into());
            };
            match accessible_text(&document.blocks, extensions, cx) {
                (_, true) => Nested::Blocks(document.blocks),
                (text, false) => Nested::Text(text.into()),
            }
        });
        match nested {
            Nested::Text(text) => text.clone(),
            Nested::Blocks(blocks) => accessible_text(blocks, extensions, cx).0.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{Input, InputAccessibility, InputState};
    use crate::text::{
        MarkdownParseContext, MarkdownPlugin, TextView, TextViewState, markdown_ast,
    };
    use gpui::{
        AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
        ParentElement as _, Render, Role, StatefulInteractiveElement as _, Styled as _,
        TestAppContext, VisualTestContext, Window, div, prelude::FluentBuilder as _,
    };

    /// Draws a code block as a title over a view of its Markdown and a field.
    struct Note {
        field: Entity<InputState>,
    }

    struct Body {
        source: String,
        text: NestedMarkdown,
    }

    impl MarkdownPlugin for Note {
        fn is_block(&self) -> bool {
            true
        }

        fn name(&self) -> &str {
            "note"
        }

        fn parse(
            &self,
            node: &markdown_ast::Node,
            _: &MarkdownParseContext<'_>,
        ) -> Option<MarkdownNode> {
            let markdown_ast::Node::Code(code) = node else {
                return None;
            };
            let body = Body {
                source: code.value.clone(),
                text: NestedMarkdown::default(),
            };
            Some(MarkdownNode::new("note", body))
        }

        fn render(&self, node: &MarkdownNode, _: &mut Window, _: &mut App) -> impl IntoElement {
            let body = node.data::<Body>().unwrap();
            div()
                .child(TextView::markdown("body", body.source.clone()).accessible(false))
                .child(Input::new(&self.field))
        }

        fn accessible_text(
            &self,
            node: &MarkdownNode,
            extensions: &MarkdownExtensions,
            cx: &App,
        ) -> Option<SharedString> {
            let body = node.data::<Body>().unwrap();
            let title = self.field.read(cx).value();
            let text = body.text.read(&body.source, extensions, cx);
            Some(format!("{title}\n{text}").into())
        }
    }

    struct Page {
        text: Entity<TextViewState>,
        field: Entity<InputState>,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let note = Note {
                field: self.field.clone(),
            };
            TextView::new(&self.text)
                .markdown_extensions(MarkdownExtensions::default().plugin(note))
        }
    }

    /// What is in each node with the role, from the top down.
    fn runs(role: &str, cx: &mut VisualTestContext) -> Vec<Vec<String>> {
        cx.run_until_parked();
        let tree = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.debug_a11y_tree_json().expect("accessibility tree")
        });
        let tree: serde_json::Value = serde_json::from_str(&tree).unwrap();
        let nodes = tree["nodes"].as_object().unwrap();
        let read = |node: &serde_json::Value| {
            let children = node["children"].as_array().unwrap().iter();
            let runs = children.map(|child| {
                let run = &nodes[child.as_str().unwrap()]["aria"];
                assert_eq!(run["role"], "TextRun");
                run["value"].as_str().unwrap().to_owned()
            });
            runs.collect()
        };
        let with_role = nodes.values().filter(|node| node["aria"]["role"] == role);
        with_role.map(read).collect()
    }

    /// The text is one document, with each line once and in the order it is drawn. Nothing else
    /// is in it: the runs of a view or a field would be taken as lines of the document, and a
    /// screen reader never gets past an empty one in the middle of a text.
    #[gpui::test]
    fn a_view_reads_as_one_document(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let source = "# Harbour\n\n- [x] done\n- [ ] open\n  1. deeper\n\n\
                      ```\nMind the tide.\n\n- first\n- ![Map](map.png)\n```\n\n\
                      | Boat | Berth |\n| --- | --- |\n| Vega | |\n| Lyra | 4 |\n\n\
                      > Quoted.\n\n7. seven\n8. eight\n";
        let (page, cx) = cx.add_window_view(|window, cx| {
            let field = cx.new(|cx| {
                let mut field = InputState::new(window, cx).default_value("Note");
                field.set_accessibility(InputAccessibility::new(Some(Role::TextInput)));
                field
            });
            Page {
                text: cx.new(|cx| TextViewState::markdown(source, cx)),
                field,
            }
        });
        cx.simulate_accessibility_activation();
        let mut lines = vec![
            "Harbour\n",
            "☑ done\n",
            "☐ open\n",
            "A. deeper\n",
            "Note\n",
            "Mind the tide.\n",
            "• first\n",
            "• Map\n",
            "Boat\n",
            "Berth\n",
            "Vega\n",
            "\n",
            "Lyra\n",
            "4\n",
            "Quoted.\n",
            "7. seven\n",
            "8. eight",
        ];
        assert_eq!(runs("Document", cx), [lines.clone()]);
        assert_eq!(runs("TextInput", cx), [["Note"]]);

        // A plugin's part follows what it draws.
        cx.update(|window, cx| {
            let field = page.read(cx).field.clone();
            field.update(cx, |field, cx| field.set_value("Warning", window, cx));
        });
        lines[4] = "Warning\n";
        assert_eq!(runs("Document", cx), [lines]);

        page.update(cx, |page, cx| {
            page.text.update(cx, |text, cx| text.set_text("", cx));
        });
        assert!(runs("Document", cx).is_empty());
    }

    struct Reader {
        text: Entity<TextViewState>,
        focus: FocusHandle,
        named: bool,
    }

    impl Render for Reader {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let text = TextView::new(&self.text);
            div()
                .id("reader")
                .role(Role::Group)
                .aria_label("Reader")
                .track_focus(&self.focus)
                .size_full()
                .child(text.when(self.named, |text| text.accessible_page("Harbour")))
        }
    }

    /// The text of a page is where the keyboard is, while the focus stays around it.
    #[gpui::test]
    fn the_text_of_a_page_is_the_place_of_the_keyboard(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (page, cx) = cx.add_window_view(|window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            Reader {
                text: cx.new(|cx| TextViewState::markdown("Mind the tide.\n\n[Map](/map)", cx)),
                focus,
                named: false,
            }
        });
        cx.simulate_accessibility_activation();
        let place = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            let tree = cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.debug_a11y_tree_json().expect("accessibility tree")
            });
            let tree: serde_json::Value = serde_json::from_str(&tree).unwrap();
            let row = tree["active_descendant_focus"].as_str();
            let id = row.or(tree["gpui_focus"].as_str()).unwrap_or_default();
            let node = &tree["nodes"][id]["aria"];
            let part = |key: &str| node[key].as_str().unwrap_or_default().to_owned();
            (part("role"), part("label"))
        };
        let is = |role: &str, name: &str| (role.to_owned(), name.to_owned());
        let set = |named: bool, text: &str, cx: &mut VisualTestContext| {
            page.update(cx, |page, cx| {
                page.named = named;
                page.text.update(cx, |state, cx| state.set_text(text, cx));
                cx.notify();
            });
        };
        assert_eq!(place(cx), is("Group", "Reader"));
        set(true, "Mind the tide.\n\n[Map](/map)", cx);
        assert_eq!(place(cx), is("Document", "Harbour"));
        cx.update(|window, cx| assert!(page.read(cx).focus.is_focused(window)));

        // The view itself has the focus after a click, with or without a name.
        cx.simulate_click(
            gpui::point(gpui::px(20.), gpui::px(10.)),
            Default::default(),
        );
        cx.update(|window, cx| assert!(!page.read(cx).focus.is_focused(window)));
        assert_eq!(place(cx), is("Document", "Harbour"));
        set(false, "Mind the tide.\n\n[Map](/map)", cx);
        assert_eq!(place(cx), is("Document", ""));
        cx.update(|window, cx| window.focus_next(cx));
        assert_eq!(place(cx), is("Link", "Map"));

        // An empty page still has its name.
        page.update_in(cx, |page, window, cx| page.focus.focus(window, cx));
        set(true, "", cx);
        assert_eq!(place(cx), is("Document", "Harbour"));
    }
}
