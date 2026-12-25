//! The row a list has its choice on, as the place of the keyboard.
//!
//! In a list the arrows move the choice while the focus stays on the list, or
//! on the field above it. A screen reader then follows the row only if the
//! element with the focus names it. A list that has the focus itself does that
//! with GPUI's `aria_active_descendant`, see [`active_row`] and
//! [`crate::A11yDisabledExt`]; a field has to name a row outside itself, see
//! [`crate::input::InputBaseState::set_active_row`].
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, FocusHandle, GlobalElementId,
    InspectorElementId, InteractiveElement, Interactivity, IntoElement, LayoutId, Pixels, Point,
    Position, Role, Size, StatefulInteractiveElement, Style, Window, accesskit,
};
use std::cell::RefCell;
use std::hash::{Hash as _, Hasher};

struct Row<'a>(&'a mut Interactivity);

impl InteractiveElement for Row<'_> {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.0
    }
}

impl StatefulInteractiveElement for Row<'_> {}

/// Make `row` the place of the keyboard, which GPUI does only while an element
/// around it has the focus.
fn follow(row: &mut Interactivity) {
    let _ = Row(row).aria_active_descendant();
}

/// A menu has the focus itself while the arrows move between its entries.
pub(crate) fn follow_chosen_entry(entry: &mut (impl Element + InteractiveElement)) {
    if entry.a11y_role() != Some(Role::MenuItem) {
        return;
    }
    let mut node = accesskit::Node::new(Role::MenuItem);
    entry.write_a11y_info(&mut node);
    if node.is_selected() == Some(true) {
        follow(entry.interactivity());
    }
}

thread_local! {
    /// Something only while a row is laid out to be drawn. The same rows are
    /// laid out to be measured, when their list may be in the middle of a change.
    static CHOSEN: RefCell<Option<Option<ElementId>>> = const { RefCell::new(None) };
    static CHOSEN_HERE: RefCell<Option<GlobalElementId>> = const { RefCell::new(None) };
}

/// An empty element to put inside every row of a [`crate::VirtualList`] that
/// has the focus itself, when the rows are made by somebody else. `chosen`
/// gives the id of the row with the choice, which becomes the place of the
/// keyboard while it is drawn. It is not asked while rows are measured, so it
/// can read the list.
pub fn active_row(chosen: impl Fn(&App) -> Option<ElementId> + 'static) -> impl IntoElement {
    ActiveRow(chosen)
}

/// Draw a row of a list, inside the id of that list. The id of the row with the
/// choice is known in full only here, and GPUI follows it only from inside a
/// row, so [`active_row`] is asked for the one and told the other.
pub(crate) fn draw_row(
    row: &mut AnyElement,
    space: Size<AvailableSpace>,
    origin: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    CHOSEN.set(Some(None));
    row.layout_as_root(space, window, cx);
    let chosen = CHOSEN.take().flatten();
    CHOSEN_HERE.set(chosen.map(|id| window.with_global_id(id, |id, _| id.clone())));
    row.prepaint_at(origin, window, cx);
    CHOSEN_HERE.take();
}

struct ActiveRow<F>(F);

impl<F: Fn(&App) -> Option<ElementId> + 'static> Element for ActiveRow<F> {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        if CHOSEN.with_borrow(Option::is_some) {
            CHOSEN.set(Some((self.0)(cx)));
        }
        let style = Style {
            position: Position::Absolute,
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // GPUI holds the state of a row while it draws what is in it. From
        // another row this would take the tooltip out of that state.
        let in_row = |chosen: &GlobalElementId| {
            window.with_global_id("here".into(), |here, _| here.starts_with(chosen))
        };
        if let Some(chosen) = CHOSEN_HERE.take().filter(in_row) {
            let mut row = Interactivity::default();
            follow(&mut row);
            prepaint_for(&chosen, row, bounds, window, cx);
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }
}

/// Make `element` the place of the keyboard while `focus` has it, for a part of
/// it that has no node of its own. It has to be drawn already in this frame,
/// and the part has to follow `focus` too, after this.
pub(crate) fn follow_part(
    element: &GlobalElementId,
    focus: &FocusHandle,
    window: &mut Window,
    cx: &mut App,
) {
    let mut part = Interactivity::default();
    let _ = Row(&mut part).track_focus(focus);
    prepaint_for(element, part, Bounds::default(), window, cx);
}

/// Tell GPUI of `element` what it would not take from outside it.
fn prepaint_for(
    element: &GlobalElementId,
    mut told: Interactivity,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let ignore = |_: &_, _, _, _: &mut _, _: &mut _| ();
    told.prepaint(Some(element), None, bounds, bounds.size, window, cx, ignore);
}

/// The accessibility node of the element at `path` from the root of the
/// window. Only outside drawing, when no element is open.
pub(crate) fn node_at(path: &[ElementId], window: &mut Window) -> Option<accesskit::NodeId> {
    let (first, rest) = path.split_first()?;
    if rest.is_empty() {
        return Some(window.with_global_id(first.clone(), |id, _| node_id(id)));
    }
    window.with_id(first.clone(), |window| node_at(rest, window))
}

/// GPUI names an element's node by the hash its id carries, and gives that hash
/// to any hasher.
fn node_id(element: &GlobalElementId) -> accesskit::NodeId {
    struct Carried(u64);
    impl Hasher for Carried {
        fn write(&mut self, _: &[u8]) {}
        fn write_u64(&mut self, hash: u64) {
            self.0 = hash;
        }
        fn finish(&self) -> u64 {
            self.0
        }
    }
    let mut carried = Carried(0);
    element.hash(&mut carried);
    accesskit::NodeId(carried.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{Input, InputAccessibility, InputState};
    use crate::{A11yDisabledExt as _, v_virtual_list};
    use gpui::{
        AppContext as _, Context, Entity, EntityInputHandler as _, ParentElement as _, Render,
        Styled as _, TestAppContext, VisualTestContext, div, px, size,
    };
    use std::{rc::Rc, time::Duration};

    fn tree(cx: &mut VisualTestContext) -> serde_json::Value {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let json = cx.update(|window, _| window.debug_a11y_tree_json());
        serde_json::from_str(&json.expect("accessibility tree")).unwrap()
    }

    /// The name of the row that has the place of the keyboard.
    fn place(tree: &serde_json::Value) -> Option<&str> {
        let row = tree["active_descendant_focus"].as_str()?;
        tree["nodes"][row]["aria"]["label"].as_str()
    }

    fn row(ix: usize, role: Role, chosen: Option<usize>) -> gpui::Stateful<gpui::Div> {
        div()
            .id(("row", ix))
            .role(role)
            .aria_label(format!("Row {ix}"))
            .aria_selected(chosen == Some(ix))
            .h(px(20.))
    }

    struct Field(Entity<InputState>, &'static str);

    impl Render for Field {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let rows = (0..3).map(|ix| row(ix, Role::ListBoxOption, None));
            let around = div()
                .id("around")
                .size_full()
                .child(Input::new(&self.0))
                .child(div().id("rows").children(rows));
            div().id(self.1).size_full().child(around)
        }
    }

    /// What makes the field the place of the keyboard again.
    type Act = fn(&Entity<InputState>, &mut VisualTestContext);

    const ACTS: [(&str, Act); 8] = [
        ("a letter", |_, cx| cx.simulate_input("a")),
        ("a letter on its way", |field, cx| {
            field.update_in(cx, |field, window, cx| {
                field.replace_and_mark_text_in_range(None, "k", None, window, cx)
            })
        }),
        ("the caret", |_, cx| cx.simulate_keystrokes("home")),
        ("all", |field, cx| {
            field.update_in(cx, |field, window, cx| field.select_all(window, cx))
        }),
        ("the wheel", |_, cx| {
            cx.simulate_event(gpui::ScrollEvent {
                position: gpui::point(px(300.), px(300.)),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-10.))),
                ..Default::default()
            })
        }),
        ("a press", |_, cx| {
            cx.simulate_click(gpui::point(px(300.), px(300.)), Default::default())
        }),
        ("another size", |_, cx| {
            cx.simulate_resize(size(px(500.), px(400.)))
        }),
        ("no focus", |_, cx| cx.update(|window, cx| window.blur(cx))),
    ];

    #[gpui::test]
    fn a_field_names_a_row_until_somebody_types(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let field = cx.new(|cx| InputState::new(window, cx));
            field.update(cx, |field, _| {
                field.set_accessibility(InputAccessibility::new(Some(Role::TextInput)));
            });
            window.activate_window();
            Field(field, "here")
        });
        cx.simulate_accessibility_activation();
        tree(cx);
        let field = view.read_with(cx, |view, _| view.0.clone());
        let name = |around: &'static str, cx: &mut VisualTestContext| {
            field.update_in(cx, |field, window, cx| {
                field.focus(window, cx);
                field.set_active_row(around, ["rows".into(), ("row", 1usize).into()], window, cx)
            });
            let tree = tree(cx);
            let id = field.read_with(cx, |field, _| field.active_row())?.0;
            let mut nodes = tree["nodes"].as_object().unwrap().values();
            let row = nodes.find(|node| node["accesskit_id"] == *id.to_string());
            Some(row.unwrap()["aria"]["label"].as_str().unwrap().to_owned())
        };
        let mut kept = Vec::new();
        for (what, act) in ACTS {
            assert_eq!(name("around", cx).as_deref(), Some("Row 1"), "{what}");
            act(&field, cx);
            tree(cx);
            if field.read_with(cx, |field, _| field.active_row().is_some()) {
                kept.push(what);
            }
        }
        assert_eq!(kept, Vec::<&str>::new());
        // The field and the row are drawn in another place, where the next one is found.
        assert_eq!(name("around", cx).as_deref(), Some("Row 1"));
        view.update(cx, |view, cx| {
            view.1 = "there";
            cx.notify();
        });
        tree(cx);
        assert_eq!(field.read_with(cx, |field, _| field.active_row()), None);
        assert_eq!(name("around", cx).as_deref(), Some("Row 1"));
        // The field is not inside such an element.
        assert_eq!(name("elsewhere", cx), None);
    }

    struct Tip(usize);

    impl Render for Tip {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let ix = self.0;
            div().size(px(10.)).debug_selector(|| format!("tip-{ix}"))
        }
    }

    struct Rows {
        chosen: Option<usize>,
        menu: bool,
        focus: FocusHandle,
    }

    impl Render for Rows {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.focus.focus(window, cx);
            let root = div().id("root").track_focus(&self.focus).size_full();
            let chosen = self.chosen;
            if self.menu {
                let entry = |ix| row(ix, Role::MenuItem, chosen).a11y_disabled(false);
                return root.role(Role::Menu).children((0..3).map(entry));
            }
            let view = cx.entity();
            let sizes = Rc::new(vec![size(px(100.), px(20.)); 100]);
            let rows = v_virtual_list(view, "list", sizes, |this, range, _, cx| {
                let (chosen, view) = (this.chosen, cx.entity());
                let rows = range.map(|ix| {
                    let view = view.clone();
                    let chosen_row = move |cx: &App| Some(("row", view.read(cx).chosen?).into());
                    row(ix, Role::ListBoxOption, chosen)
                        .tooltip(move |_, cx| cx.new(|_| Tip(ix)).into())
                        .child(active_row(chosen_row))
                });
                rows.collect()
            });
            root.role(Role::ListBox).child(rows.size_full())
        }
    }

    #[gpui::test]
    fn the_chosen_row_is_the_place_of_the_keyboard(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for menu in [true, false] {
            let (view, cx) = cx.add_window_view(|_, cx| Rows {
                chosen: None,
                menu,
                focus: cx.focus_handle(),
            });
            cx.simulate_accessibility_activation();
            // Row 90 is not drawn.
            for (chosen, name) in [(None, None), (Some(2), Some("Row 2")), (Some(90), None)] {
                view.update(cx, |view, cx| {
                    view.chosen = chosen;
                    cx.notify();
                });
                assert_eq!(place(&tree(cx)), name, "menu {menu}, {chosen:?}");
            }
        }
    }

    #[gpui::test]
    fn the_chosen_row_keeps_its_tooltip(cx: &mut TestAppContext) {
        cx.update(crate::init);
        for reader in [false, true] {
            let (_, cx) = cx.add_window_view(|_, cx| Rows {
                chosen: Some(2),
                menu: false,
                focus: cx.focus_handle(),
            });
            if reader {
                cx.simulate_accessibility_activation();
            }
            let tips = ["tip-1", "tip-2", "tip-3"];
            let shown = tips.map(|tip| {
                // To the row from outside the rows.
                for y in [2010., 20. * tip[4..].parse::<f32>().unwrap() + 10.] {
                    cx.simulate_mouse_move(gpui::point(px(50.), px(y)), None, Default::default());
                }
                cx.executor().advance_clock(Duration::from_millis(900));
                for _ in 0..2 {
                    cx.run_until_parked();
                    cx.update(|window, cx| window.draw(cx).clear(cx));
                }
                cx.debug_bounds(tip).is_some()
            });
            assert_eq!(shown, [true; 3], "with a screen reader: {reader}");
        }
    }
}
