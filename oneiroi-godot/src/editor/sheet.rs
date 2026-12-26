//! The values of the picked node as a table, beside the graph.

use std::rc::Rc;

use godot::{
    classes::{
        Control, Font, HBoxContainer, IControl, IVBoxContainer, Label, OptionButton,
        ScrollContainer, VBoxContainer,
        control::{MouseFilter, SizeFlags},
        text_server::OverrunBehavior,
    },
    global::HorizontalAlignment,
    prelude::*,
};
use oneiroi_document::{Document, Host, Sheet, SheetValues, Table};

/// How many characters the narrowest column has: a number with its sign and four digits
/// behind the point.
const NARROWEST: usize = 11;

/// The rows of a table. Only those which are seen are drawn, so a long one costs no more
/// than a short one.
#[derive(GodotClass)]
#[class(tool, init, internal, base=Control)]
struct OneiroiRows {
    base: Base<Control>,
    table: Option<Rc<Table>>,
    scroll: Option<Gd<ScrollContainer>>,
}

/// How everything of a table is written.
struct Look {
    font: Gd<Font>,
    size: i32,
    /// Of one character, as all have the same width.
    character: f32,
    line: f32,
    /// How wide the numbers of the rows and groups are, and each column behind them.
    lead: f32,
    columns: Vec<f32>,
}

#[godot_api]
impl IControl for OneiroiRows {
    fn draw(&mut self) {
        let (Some(table), Some(look), Some(scroll)) =
            (self.table.clone(), self.look(), self.scroll.clone())
        else {
            return;
        };
        self.draw_table(&table, &look, &scroll);
    }
}

impl OneiroiRows {
    fn look(&self) -> Option<Look> {
        let base = self.base();
        let themed = |ty: &str, name: &str| base.get_theme_font_ex(name).theme_type(ty).done();
        let font = themed("EditorFonts", "source")?;
        let size = base.get_theme_font_size_ex("source_size");
        let size = size.theme_type("EditorFonts").done().max(1);
        let character = font.get_string_size_ex("0").font_size(size).done().x;
        let wide = |characters: usize| (characters + 2) as f32 * character;
        let columns = self.table.iter().flat_map(|table| table.columns.iter());
        let columns = columns.map(|column| wide(column.label.len().max(NARROWEST)));
        Some(Look {
            line: (font.get_height_ex().font_size(size).done() * 1.25).ceil(),
            lead: wide(lead_text(self.table.as_ref()?, usize::MAX).len()),
            columns: columns.collect(),
            font,
            size,
            character,
        })
    }

    fn set_table(&mut self, table: Option<Rc<Table>>) {
        self.table = table;
        let size = self.look().map_or(Vector2::ZERO, |look| {
            let rows = self.table.as_ref().map_or(0, |table| table.kept());
            let width = look.lead + look.columns.iter().sum::<f32>();
            Vector2::new(width, (rows + 1) as f32 * look.line)
        });
        let mut base = self.base_mut();
        base.set_custom_minimum_size(size);
        base.queue_redraw();
    }

    fn draw_table(&mut self, table: &Table, look: &Look, scroll: &Gd<ScrollContainer>) {
        let from = Vector2::new(scroll.get_h_scroll() as f32, scroll.get_v_scroll() as f32);
        let seen = scroll.get_size();
        let base = self.base();
        let color = |name: &str| base.get_theme_color_ex(name).theme_type("Editor").done();
        let (plain, behind) = (color("font_color"), color("dark_color_1"));
        drop(base);
        let faint = Color { a: 0.55, ..plain };
        let canvas = self.to_gd();
        // `right` is where the text ends.
        let write = |text: &str, right: f32, top: f32, wide: f32, color: Color| {
            let ascent = look.font.get_ascent_ex().font_size(look.size).done();
            let at = Vector2::new(right - wide, top + ascent + look.line * 0.1);
            canvas
                .draw_string_ex(&look.font, at, text)
                .alignment(HorizontalAlignment::RIGHT)
                .width(wide - look.character)
                .font_size(look.size)
                .modulate(color)
                .done();
        };
        // The first line is what the columns are called, and stays where it is.
        let first = (from.y / look.line) as usize;
        let rows = first..(first + (seen.y / look.line) as usize + 1).min(table.kept());
        let mut right = look.lead;
        for (index, wide) in look.columns.iter().enumerate() {
            right += wide;
            if right < from.x + look.lead || right - wide > from.x + seen.x {
                continue;
            }
            for row in rows.clone() {
                let text = table.text(row, index).unwrap_or_default();
                write(&text, right, (row + 1) as f32 * look.line, *wide, plain);
            }
        }
        // And so do the numbers of the rows, over what is scrolled below them.
        let mut ground = self.base().clone();
        let lead = Vector2::new(look.lead, seen.y);
        ground.draw_rect(Rect2::new(from, lead), behind);
        for row in rows {
            let top = (row + 1) as f32 * look.line;
            let text = lead_text(table, row);
            write(&text, from.x + look.lead, top, look.lead, faint);
        }
        let line = Vector2::new(seen.x, look.line);
        ground.draw_rect(Rect2::new(from, line), behind);
        let mut right = look.lead;
        for (column, wide) in table.columns.iter().zip(&look.columns) {
            right += wide;
            if right - wide >= from.x + look.lead - 1.0 {
                write(&column.label, right, from.y, *wide, faint);
            }
        }
        let text = lead_text(table, usize::MAX);
        write(&text, from.x + look.lead, from.y, look.lead, faint);
    }
}

/// The numbers of a row and of its group. Of a row which is not there, what is above them.
fn lead_text(table: &Table, row: usize) -> String {
    let above = row >= table.kept();
    let number = match above {
        true => "row".to_string(),
        false => row.to_string(),
    };
    let group = match above {
        true => table.groups.map(|_| "group".to_string()),
        false => table.group(row).map(|group| group.to_string()),
    };
    match group {
        Some(group) => format!("{group:>6} {number:>6}"),
        None => format!("{number:>6}"),
    }
}

/// Lets somebody pick an output and shows its values.
#[derive(GodotClass)]
#[class(tool, init, internal, base=VBoxContainer)]
pub struct OneiroiSheet {
    base: Base<VBoxContainer>,
    /// Only while it is open: it has a thread and all results.
    sheet: Option<Sheet>,
    tables: Vec<Rc<Table>>,
    outputs: Option<Gd<OptionButton>>,
    status: Option<Gd<Label>>,
    rows: Option<Gd<OneiroiRows>>,
}

#[godot_api]
impl IVBoxContainer for OneiroiSheet {
    fn ready(&mut self) {
        let mut outputs = OptionButton::new_alloc();
        outputs.set_tooltip_text("The output of the node whose values are shown");
        let mut picked = outputs.signals();
        picked
            .item_selected()
            .connect_other(self, |this, _| this.fill());
        let mut status = Label::new_alloc();
        status.set_h_size_flags(SizeFlags::EXPAND_FILL);
        status.set_text_overrun_behavior(OverrunBehavior::TRIM_ELLIPSIS);
        status.set_mouse_filter(MouseFilter::PASS);
        let mut head = HBoxContainer::new_alloc();
        head.add_child(&outputs);
        head.add_child(&status);

        let mut rows = OneiroiRows::new_alloc();
        rows.set_h_size_flags(SizeFlags::EXPAND_FILL);
        let mut scroll = ScrollContainer::new_alloc();
        scroll.set_v_size_flags(SizeFlags::EXPAND_FILL);
        scroll.add_child(&rows);
        rows.bind_mut().scroll = Some(scroll.clone());
        let again = rows.callable("queue_redraw").unbind(1);
        let bars = [
            scroll.get_v_scroll_bar().map(|bar| bar.upcast::<Control>()),
            scroll.get_h_scroll_bar().map(|bar| bar.upcast()),
        ];
        for mut bar in bars.into_iter().flatten() {
            bar.connect("value_changed", &again);
        }
        let mut base = self.base_mut();
        base.add_child(&head);
        base.add_child(&scroll);
        drop(base);
        (self.outputs, self.status, self.rows) = (Some(outputs), Some(status), Some(rows));
        self.fill();
    }
}

#[godot_api]
impl OneiroiSheet {
    /// How many rows are there to look at.
    #[cfg(feature = "check")]
    #[func]
    fn row_count(&self) -> i64 {
        self.table().map_or(0, |table| table.kept() as i64)
    }

    #[cfg(feature = "check")]
    #[func]
    fn text(&self, row: i64, column: i64) -> GString {
        let table = self.table();
        let text = table.and_then(|table| table.text(row as usize, column as usize));
        GString::from(&text.unwrap_or_default())
    }
}

impl OneiroiSheet {
    /// Opens or closes it. A closed one forgets everything.
    pub fn open(&mut self, open: bool) {
        self.sheet = open.then(Sheet::default);
        if !open {
            self.tables.clear();
            self.fill();
        }
        self.base_mut().set_visible(open);
    }

    pub fn is_open(&self) -> bool {
        self.sheet.is_some()
    }

    /// Follows `node` of the open graph, or all of the graph. For every frame.
    pub fn follow<H: Host>(
        &mut self,
        document: &Document<H>,
        node: Option<oneiroi::graph::NodeId>,
    ) {
        let Some(sheet) = &mut self.sheet else {
            return;
        };
        sheet.ask(document, node);
        let values = sheet.receive();
        let waits = sheet.waits();
        if let Some(SheetValues { tables, .. }) = values {
            let problem = tables.as_ref().err().cloned();
            self.show(tables.unwrap_or_default());
            if let Some(problem) = problem {
                self.say(&problem);
            }
        }
        // What is shown is of before. It gets paler instead of flickering away.
        if let Some(rows) = &mut self.rows {
            let shade = if waits { 0.6 } else { 1.0 };
            rows.set_modulate(Color::from_rgba(1.0, 1.0, 1.0, shade));
        }
    }

    fn show(&mut self, tables: Vec<Table>) {
        self.tables = tables.into_iter().map(Rc::new).collect();
        let Some(outputs) = &mut self.outputs else {
            return;
        };
        let labels = self.tables.iter().map(|table| table.label.as_str());
        let shown = 0..outputs.get_item_count();
        let shown: Vec<_> = shown
            .map(|at| outputs.get_item_text(at).to_string())
            .collect();
        if !labels.clone().eq(shown.iter().map(String::as_str)) {
            // The same output stays picked if the next node has it too.
            let before = shown.get(outputs.get_selected() as usize);
            let same = labels
                .clone()
                .position(|label| Some(label) == before.map(String::as_str));
            outputs.clear();
            for label in labels {
                outputs.add_item(label);
            }
            if outputs.get_item_count() > 0 {
                outputs.select(same.unwrap_or(0) as i32);
            }
        }
        self.fill();
    }

    fn table(&self) -> Option<&Rc<Table>> {
        let picked = self.outputs.as_ref()?.get_selected();
        self.tables.get(usize::try_from(picked).ok()?)
    }

    fn say(&mut self, text: &str) {
        if let Some(status) = &mut self.status {
            status.set_text(text);
            status.set_tooltip_text(text);
        }
    }

    /// Shows the output which is picked.
    fn fill(&mut self) {
        let table = self.table().cloned();
        let said = table.as_ref().map_or_else(
            || "Nothing to read: there are no values, or they are made for each pixel".into(),
            |table| about(table),
        );
        self.say(&said);
        if let Some(outputs) = &mut self.outputs {
            outputs.set_visible(!self.tables.is_empty());
        }
        if let Some(rows) = &mut self.rows {
            rows.bind_mut().set_table(table);
        }
    }
}

/// How much there is of a table.
fn about(table: &Table) -> String {
    let some = |count: usize, one: &str, more: &str| match count {
        1 => format!("1 {one}"),
        count => format!("{count} {more}"),
    };
    let mut said = vec![some(table.rows, "row", "rows")];
    said.extend(table.groups.map(|groups| some(groups, "group", "groups")));
    if let Some(references) = table
        .references
        .filter(|references| *references as usize != table.rows)
    {
        said.push(some(references as usize, "reference", "references"));
    }
    if table.kept() < table.rows {
        said.push(format!("the first {} are shown", table.kept()));
    }
    format!("{} of {}", said.join(", "), table.ty.name)
}
