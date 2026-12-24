//! How the interface looks: its colours, sizes and spacing, and the small
//! parts every panel is made of. Panels take all of it from here, so that the
//! same thing looks the same everywhere, and is dense without saying so.

use std::{borrow::Borrow, sync::LazyLock};

use iced::{
    Border, Center, Color, Element, Fill, Theme,
    advanced::Widget as _,
    border, color,
    theme::palette::{Pair, Seed},
    widget::{
        Button, Container, PickList, Row, Text, TextInput, button, column, container, pick_list,
        row, text, text::IntoFragment, text_input,
    },
};

/// What says something about something else: hints, units, buttons.
pub const SMALL: u32 = 11;
/// Names and values.
pub const BODY: u32 = 12;
/// What a node or a panel is called.
pub const TITLE: u32 = 13;

/// Of a list, whose rows belong together.
pub const TIGHT: f32 = 2.0;
/// Of what is read as one, like buttons which exclude each other.
pub const NEAR: f32 = 4.0;
/// Of rows, and of what is in them.
pub const GAP: f32 = 6.0;
/// Of panels, and around them.
pub const WIDE: f32 = 8.0;

/// How wide the menu of files is, for the names of files.
pub const FILE: f32 = 190.0;
/// How wide the name of an input is, so that all fields start at one line.
pub const NAME: u32 = 120;

/// The room a scrollbar takes beside what scrolls.
pub const SCROLLBAR: f32 = 14.0;

/// Around the text of what is pressed, above and beside it.
const CONTROL: [f32; 2] = [TIGHT, GAP];
const CORNER: f32 = 3.0;
/// How wide and high a color is shown.
const SWATCH: [f32; 2] = [28.0, 18.0];

/// What is not needed to work with the editor, only to understand it.
pub const MUTED: Color = color!(0xa1a1aa);
/// What went wrong, or is missing.
pub const ERROR: Color = color!(0xf05252);
/// What the user should know about, but nothing is broken.
pub const WARNING: Color = color!(0xffbf66);
/// What went well.
pub const GOOD: Color = color!(0x59cc73);
/// What is about `x`, `y` and `z` in the viewport.
pub const AXES: [Color; 3] = [color!(0xe5484d), color!(0x46a758), color!(0x4c8dff)];
/// Behind the title of a node, and of the one the preview shows.
pub const HEADER: Color = color!(0x131417);
pub const HEADER_SHOWN: Color = color!(0x265999);

/// Grey, so that the one accent stands out, and does not change how the
/// colours of the preview are seen.
pub fn theme() -> Theme {
    static THEME: LazyLock<Theme> = LazyLock::new(|| {
        Theme::custom(
            "Oneiroi",
            Seed {
                background: color!(0x26272a),
                text: color!(0xe4e4e7),
                primary: color!(0x3f6fd8),
                success: GOOD,
                warning: WARNING,
                danger: ERROR,
            },
        )
    });
    THEME.clone()
}

pub fn body<'a>(content: impl IntoFragment<'a>) -> Text<'a> {
    text(content).size(BODY)
}

pub fn small<'a>(content: impl IntoFragment<'a>) -> Text<'a> {
    text(content).size(SMALL)
}

pub fn title<'a>(content: impl IntoFragment<'a>) -> Text<'a> {
    text(content).size(TITLE)
}

/// A hint, which steps back behind everything else.
pub fn hint<'a>(content: impl IntoFragment<'a>) -> Text<'a> {
    small(content).color(MUTED)
}

/// `content` on one line, cut where there is no more room.
pub fn cut(content: Text<'_>) -> Text<'_> {
    content
        .wrapping(text::Wrapping::None)
        .ellipsis(text::Ellipsis::End)
}

/// A button which does something.
pub fn action<'a, Message>(
    label: impl IntoFragment<'a>,
    message: Message,
) -> Button<'a, Message, Text<'a>> {
    pressable(small(label), message)
}

/// An [`action`] which there is nothing to do for without a `message`.
pub fn action_if<'a, Message>(
    label: impl IntoFragment<'a>,
    message: Option<Message>,
) -> Button<'a, Message, Text<'a>> {
    button(small(label))
        .padding(CONTROL)
        .style(quiet)
        .on_press_maybe(message)
}

/// Whatever is in it, a button which looks like [`action`].
pub fn pressable<'a, Message, W>(content: W, message: Message) -> Button<'a, Message, W> {
    button(content)
        .padding(CONTROL)
        .style(quiet)
        .on_press(message)
}

/// A button for something which is on or off, or one of several to pick
/// from: filled with the accent if it is `on`.
pub fn choice<'a, Message>(
    label: impl IntoFragment<'a>,
    on: bool,
    message: Message,
) -> Button<'a, Message, Text<'a>> {
    action(label, message).style(match on {
        true => accent,
        false => quiet,
    })
}

/// A tab, filled with the accent if it is the one `open`.
pub fn tab<'a, Message, W>(content: W, open: bool, message: Message) -> Button<'a, Message, W> {
    pressable(content, message)
        .padding([TIGHT, WIDE])
        .style(match open {
            true => accent,
            false => quiet,
        })
}

/// A button which shows `color` and opens its picker, with a border while that is `open`.
pub fn swatch<'a, Message: 'a>(
    color: Color,
    open: bool,
    message: Message,
) -> Button<'a, Message, iced::widget::Space> {
    button(iced::widget::space().width(SWATCH[0]).height(SWATCH[1]))
        .padding(0)
        .style(move |theme: &Theme, status| {
            let palette = theme.palette();
            let edge = match (open, status) {
                (true, _) => palette.primary.base.color,
                (false, button::Status::Hovered) => palette.background.base.text,
                (false, _) => palette.background.strong.color,
            };
            button::Style {
                background: Some(color.into()),
                border: border::rounded(CORNER).width(1).color(edge),
                ..button::Style::default()
            }
        })
        .on_press(message)
}

/// The heading of a section, which folds it.
pub fn heading<'a, Message: 'a, W>(content: W, message: Message) -> Button<'a, Message, W> {
    button(content)
        .padding([TIGHT, 0.0])
        .width(iced::Fill)
        .style(bare)
        .on_press(message)
}

/// A button which is only a sign, like the one which closes a tab.
pub fn sign<'a, Message>(sign: &'a str, message: Message) -> Button<'a, Message, Text<'a>> {
    button(small(sign).center())
        .padding([0.0, NEAR])
        .style(bare)
        .on_press(message)
}

/// A field to type into.
pub fn field<'a, Message: Clone>(
    hint: impl IntoFragment<'a>,
    value: impl IntoFragment<'a>,
) -> TextInput<'a, Message> {
    // Less beside it than in a button: every digit counts.
    text_input(hint, value).size(BODY).padding([TIGHT, NEAR])
}

/// The look of a field, with a red border if what is typed is no value.
pub fn typed(valid: bool) -> impl Fn(&Theme, text_input::Status) -> text_input::Style {
    move |theme, status| {
        let mut style = text_input::default(theme, status);
        if !valid {
            style.border.color = ERROR;
        }
        style
    }
}

/// A list to pick one of `options` from.
pub fn picker<'a, T, L, V, Message>(
    picked: Option<V>,
    options: L,
    name: impl Fn(&T) -> String + 'a,
) -> PickList<'a, T, L, V, Message>
where
    T: PartialEq + Clone + 'a,
    L: Borrow<[T]> + 'a,
    V: Borrow<T> + 'a,
    Message: Clone,
{
    pick_list(picked, options, name)
        .text_size(SMALL)
        .padding(CONTROL)
}

/// A name with its field and what can be done with it, on one line.
pub fn field_row<'a, Message: 'a>(
    name: Element<'a, Message>,
    field: Element<'a, Message>,
    actions: impl IntoIterator<Item = Element<'a, Message>>,
) -> Element<'a, Message> {
    line([name, field].into_iter().chain(actions))._boxed()
}

/// Like [`field_row`], for a field which needs the whole width: it goes
/// under its name.
pub fn field_below<'a, Message: 'a>(
    name: Element<'a, Message>,
    field: Element<'a, Message>,
    actions: impl IntoIterator<Item = Element<'a, Message>>,
) -> Element<'a, Message> {
    let name = container(name).width(Fill)._boxed();
    column![
        line([name].into_iter().chain(actions)),
        container(field).padding(iced::Padding::ZERO.left(WIDE)),
    ]
    .spacing(NEAR)
    ._boxed()
}

/// What belongs to each other, on one line.
pub fn line<'a, Message>(
    parts: impl IntoIterator<Item = Element<'a, Message>>,
) -> Row<Element<'a, Message>> {
    row(parts).spacing(GAP).align_y(Center)
}

/// The bar over a panel.
pub fn bar(_theme: &Theme) -> container::Style {
    container::background(HEADER)
}

/// Around a panel.
pub fn panel(theme: &Theme) -> container::Style {
    let palette = theme.palette();
    container::background(palette.background.weakest.color).border(Border {
        width: 1.0,
        radius: CORNER.into(),
        color: palette.background.weak.color,
    })
}

/// A box over everything else, for what is shown on hover.
pub fn floating<'a, W>(content: W) -> Container<'a, W> {
    container(content)
        .padding([NEAR, WIDE])
        .style(|theme: &Theme| {
            let palette = theme.palette();
            container::background(HEADER).border(Border {
                width: 1.0,
                radius: CORNER.into(),
                color: palette.background.strong.color,
            })
        })
}

fn quiet(theme: &Theme, status: button::Status) -> button::Style {
    let background = &theme.palette().background;
    filled(
        [background.weak, background.strong, background.neutral],
        status,
    )
}

/// The look of what is picked or on.
fn accent(theme: &Theme, status: button::Status) -> button::Style {
    let primary = &theme.palette().primary;
    // The brighter one under the cursor would get black text.
    let text_color = primary.base.text;
    button::Style {
        text_color,
        ..filled([primary.base, primary.strong, primary.weak], status)
    }
}

fn bare(theme: &Theme, status: button::Status) -> button::Style {
    let text = theme.palette().background.base.text;
    button::Style {
        background: None,
        text_color: match status {
            button::Status::Hovered | button::Status::Pressed => text,
            button::Status::Active | button::Status::Disabled => MUTED,
        },
        ..button::Style::default()
    }
}

/// Filled with one of the colours it has at rest, below the mouse and pressed.
fn filled([rest, hovered, pressed]: [Pair; 3], status: button::Status) -> button::Style {
    let pair = match status {
        button::Status::Active | button::Status::Disabled => rest,
        button::Status::Hovered => hovered,
        button::Status::Pressed => pressed,
    };
    button::Style {
        background: Some(pair.color.into()),
        text_color: match status {
            button::Status::Disabled => pair.text.scale_alpha(0.5),
            _ => pair.text,
        },
        border: border::rounded(CORNER),
        ..button::Style::default()
    }
}
