//! A list which scrolls, of which only the rows on the screen are made: how many
//! there are costs nothing.

use std::ops::Range;

use iced::advanced::Widget;
use iced::widget::{keyed_column, responsive, scrollable, space};
use iced::{Element, Fill, Padding};

use crate::style;

/// How high a row is, a line of text in a button.
pub const ROW: f32 = 20.0;
/// From one row to the next.
const STEP: f32 = ROW + style::TIGHT;

/// How high a list has to be to show `count` rows.
pub const fn height(count: usize) -> f32 {
    count as f32 * STEP
}

/// The rows of `count` which are seen where `height` is shown from `offset` on.
fn seen(count: usize, offset: f32, height: f32) -> Range<usize> {
    // Fewer rows than before end the list further up.
    let last = (count as f32 * STEP - height).max(0.0);
    let offset = offset.clamp(0.0, last);
    let first = (offset / STEP) as usize;
    let end = ((offset + height) / STEP).ceil() as usize;
    first..end.min(count)
}

/// `count` rows of which `row` makes one, scrolled down by `offset`. When it is
/// scrolled, `scrolled` gets the new one.
pub fn rows<'a, Message: 'a>(
    count: usize,
    offset: f32,
    row: impl Fn(usize) -> Element<'a, Message> + 'a,
    scrolled: impl Fn(f32) -> Message + Clone + 'a,
) -> Element<'a, Message> {
    responsive(move |size| {
        let seen = seen(count, offset, size.height);
        let room = |rows: usize| space().height(rows as f32 * STEP)._boxed();
        // A row keeps its state, like the cursor of a field, by its place in the
        // list and not in what is seen of it.
        let mut content = keyed_column([(usize::MAX, room(seen.start))]);
        for index in seen.clone() {
            let row = iced::widget::container(row(index)).height(STEP);
            content = content.push(
                index,
                row.padding(Padding::ZERO.bottom(style::TIGHT))._boxed(),
            );
        }
        content = content.push(usize::MAX - 1, room(count - seen.end));
        let scrolled = scrolled.clone();
        scrollable(content.padding(Padding::ZERO.right(style::SCROLLBAR)))
            .width(Fill)
            .height(Fill)
            .on_scroll(move |view| scrolled(view.viewport.absolute_offset().y))
    })
    ._boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_on_the_screen_is_made_and_no_others() {
        for (count, offset, height) in [
            (500, 0.0, 200.0),
            (500, 1234.5, 200.0),
            (500, 500.0 * STEP - 200.0, 200.0),
            // Scrolled far down before most were filtered out.
            (12, 9000.0, 200.0),
            (3, 9000.0, 200.0),
            (0, 50.0, 200.0),
        ] {
            let seen = seen(count, offset, height);
            let at = offset.min((count as f32 * STEP - height).max(0.0));
            for index in 0..count {
                let top = index as f32 * STEP - at;
                let shown = top < height && top + STEP > 0.0;
                assert_eq!(
                    seen.contains(&index),
                    shown,
                    "{index} of {count} at {offset}"
                );
            }
        }
    }
}
