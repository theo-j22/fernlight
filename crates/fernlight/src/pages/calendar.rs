//! When the followed series have new episodes.

use chrono::{Datelike, Days, Local, Months, NaiveDate};
use fernlight_core::calendar::{Airing, DAYS_AHEAD, DAYS_BACK, MONTHS_BACK, followed, month_page};
use windows_reactor::*;

use crate::native;
use crate::picture::{POSTER_WIDTH, picture};
use crate::services::{now, services};
use crate::shell::show_details;
use crate::ui::*;

const MOST_IN_DAY: usize = 3;

pub struct Calendar {
    scroller: Scroller,
    episodes: Option<Vec<Airing>>,
    failed: usize,
    followed: usize,
    range: usize,
    month: NaiveDate,
    _job: Job,
}

pub enum CalendarMsg {
    Found { episodes: Vec<Airing>, failed: usize, followed: usize },
    Range(usize),
    Month(NaiveDate),
}

fn today() -> NaiveDate {
    Local::now().date_naive()
}

fn first_of(day: NaiveDate) -> NaiveDate {
    day.with_day(1).unwrap_or(day)
}

impl Component for Calendar {
    type Input = u64;
    type Message = CalendarMsg;

    fn create(visit: &u64, context: &ComponentContext<Self>) -> Self {
        let job = work(context, async {
            let services = services();
            services.addons.ensure_loaded().await;
            let series = followed(&services.library.entries(), &services.progress.all(), now());
            let count = series.len();
            let (episodes, failed) = services.calendar.get(series).await;
            CalendarMsg::Found { episodes, failed, followed: count }
        });
        Self {
            scroller: Scroller::new(*visit),
            episodes: None,
            failed: 0,
            followed: 0,
            range: kept(*visit, "range").unwrap_or(0),
            month: kept(*visit, "month").unwrap_or_else(|| first_of(today())),
            _job: job,
        }
    }

    fn update(&mut self, message: CalendarMsg, context: &ComponentContext<Self>) {
        let visit = *context.input();
        match message {
            CalendarMsg::Found { episodes, failed, followed } => (self.episodes, self.failed, self.followed) = (Some(episodes), failed, followed),
            CalendarMsg::Range(at) => {
                self.range = at;
                keep(visit, "range", at);
            }
            CalendarMsg::Month(month) => {
                self.month = month;
                keep(visit, "month", month);
            }
        }
    }

    fn view(&self, _: &u64, context: &mut ViewContext<Self>) -> View {
        let look = context.use_context(&LOOK);
        let mut parts = Parts::new();
        parts.add("title", title("Calendar")).add("range", tabs(&["Coming up", "Last 7 days", "Month"], self.range, context.callback(CalendarMsg::Range)));
        let Some(episodes) = &self.episodes else {
            parts.add("waiting", skeleton(Shapes::Cards));
            return page(&self.scroller, parts.stack(16.0));
        };
        let (today, coming, by_month) = (today(), self.range == 0, self.range == 2);
        let mut shown: Vec<(NaiveDate, &Airing)> = Vec::new();
        if !by_month {
            shown = episodes.iter().map(|a| (a.day(&Local), a)).collect();
            shown.retain(|(day, _)| if coming { *day >= today } else { *day < today && *day >= today - Days::new(DAYS_BACK) });
            shown.sort_by_key(|(day, _)| *day);
            if !coming {
                shown.reverse();
            }
        }
        let none = if coming { "None of your series has a date for its next episode." } else { "Nothing new in the last 7 days." };
        let note = join([
            (self.followed == 0).then(|| "Series in your library, and those you have watched in the last three months, appear here.".to_owned()),
            (self.followed > 0 && shown.is_empty() && !by_month).then(|| none.to_owned()),
            (self.failed > 0).then(|| format!("{} of {} series could not be looked up.", self.failed, self.followed)),
        ]);
        parts.when(!note.is_empty(), "note", || quiet(&note).text_wrapping(TextWrapping::Wrap).into());
        if by_month {
            parts.add("month", self.month(episodes, today, &look, context));
        } else {
            let columns = look.across(320.0, 12.0);
            let rows = shown.chunks(columns).enumerate().map(|(at, row)| {
                let cards = row.iter().enumerate().map(|(column, (day, airing))| {
                    keyed(format!("{} {}", airing.series.id, airing.episode.id), Border::new().grid_column(column as i32).content(card(airing, &day_name(*day, today))))
                });
                keyed(at, Grid::new().columns(vec![GridLength::Star(1.0); columns]).column_spacing(12.0).keyed_children(cards))
            });
            parts.add("cards", StackPanel::new().spacing(12.0).keyed_children(rows));
        }
        page(&self.scroller, parts.stack(16.0))
    }
}

impl Calendar {
    fn month(&self, episodes: &[Airing], today: NaiveDate, look: &Look, context: &ViewContext<Self>) -> View {
        let present = first_of(today);
        let turn = |code: &str, name: &str, to: NaiveDate, on: bool| {
            Button::new().on_click(context.callback(move |()| CalendarMsg::Month(to))).automation_name(name).is_enabled(on).content(glyph(code, 12.0))
        };
        let earlier = turn("\u{E76B}", "Month before", self.month - Months::new(1), self.month > present - Months::new(MONTHS_BACK));
        let later = turn("\u{E76C}", "Next month", self.month + Months::new(1), self.month < today + Days::new(DAYS_AHEAD) - Days::new(27));
        let head = StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children((
            earlier,
            later,
            button("Today", context.callback(move |()| CalendarMsg::Month(present))),
            section(&native::date(self.month, "MMMM yyyy")).margin(Thickness::new(8.0, 0.0, 0.0, 0.0)).vertical_alignment(VerticalAlignment::Center),
        ));
        let days = month_page(self.month, native::first_day_of_week());
        let mut grid = Parts::new();
        for (at, day) in days.iter().enumerate() {
            if at < 7 {
                grid.add(format!("name {at}"), quiet(&native::date(*day, "ddd")).margin(Thickness::new(8.0, 0.0, 0.0, 0.0)).grid_column(at as i32));
            }
            let on_day: Vec<&Airing> = episodes.iter().filter(|a| a.day(&Local) == *day).collect();
            grid.add(at, self.day_box(*day, today, &on_day, look).grid_row(at as i32 / 7 + 1).grid_column(at as i32 % 7));
        }
        let rows = std::iter::once(GridLength::Auto).chain(std::iter::repeat_n(GridLength::Auto, days.len().div_ceil(7)));
        StackPanel::new()
            .spacing(12.0)
            .children((
                head,
                grid.grid().column_spacing(4.0).row_spacing(4.0).columns(vec![GridLength::Star(1.0); 7]).rows(rows),
                quiet("★ marks the first episode of a series or a season."),
            ))
            .into()
    }

    fn day_box(&self, day: NaiveDate, today: NaiveDate, episodes: &[&Airing], look: &Look) -> Border {
        let is_today = day == today;
        let number = TextBlock::new().text(day.day().to_string()).font_weight(weight(if is_today { 600 } else { 400 })).margin(Thickness::new(6.0, 2.0, 0.0, 2.0));
        let more = episodes.len() > MOST_IN_DAY + 1;
        let mut list = Parts::new();
        list.add("number", number);
        for (at, airing) in episodes.iter().take(if more { MOST_IN_DAY } else { MOST_IN_DAY + 1 }).enumerate() {
            list.add(at, line(airing));
        }
        list.when(more, "more", || {
            let all = episodes.iter().enumerate().map(|(at, a)| keyed(at, line(a)));
            bare_button(|| {})
                .padding(Thickness::xy(6.0, 2.0))
                .content(TextBlock::new().text(format!("{} more", episodes.len() - MOST_IN_DAY)).font_size(12.0))
                .flyout_with(Flyout::rich(StackPanel::new().width(320.0).keyed_children(all)))
        });
        let (brush, thick): (Brush, f64) = if is_today { (ThemeBrush::Accent.into(), 2.0) } else { (ThemeBrush::CardStroke.into(), 1.0) };
        Border::new()
            .min_height(104.0)
            .corner_radius(4.0)
            .padding(2.0)
            .background(look.card())
            .border_brush(brush)
            .border_thickness(thick)
            .opacity(if day.month() == self.month.month() { 1.0 } else { 0.5 })
            .content(list.stack(0.0))
    }
}

fn line(airing: &Airing) -> View {
    let premiere = airing.is_premiere();
    let text = format!("{}{}", if premiere { "★ " } else { "" }, airing.series.name);
    let about = join([
        Some(airing.series.name.clone()),
        Some(airing.episode.label()),
        Some(airing.episode.title.clone()),
        airing.has_time().then(|| native::time(airing.at.with_timezone(&Local))),
    ]);
    let series = airing.series.clone();
    let words = one_line(TextBlock::new().text(join([Some(text), Some(airing.episode.label())]))).font_size(12.0).font_weight(weight(if premiere { 600 } else { 400 }));
    let line = bare_button(move || show_details(&series))
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .padding(Thickness::xy(6.0, 2.0))
        .automation_name(&about)
        .content(words)
        .tooltip(&about);
    hand(line).into()
}

fn day_name(day: NaiveDate, today: NaiveDate) -> String {
    match (day - today).num_days() {
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        -1 => "Yesterday".into(),
        _ => native::date(day, if day.year() == today.year() { "dddd, d MMMM" } else { "dddd, d MMMM yyyy" }),
    }
}

fn card(airing: &Airing, day: &str) -> View {
    let detail = join([
        airing.is_premiere().then(|| "★ Premiere".to_owned()),
        Some(airing.episode.label()),
        Some(airing.episode.title.clone()),
        airing.has_time().then(|| native::time(airing.at.with_timezone(&Local))),
    ]);
    let labels = StackPanel::new().spacing(2.0).grid_column(1).vertical_alignment(VerticalAlignment::Center).children((
        one_line(TextBlock::new().text(day)),
        one_line(strong(&airing.series.name)),
        one_line(quiet(&detail)),
    ));
    let poster = Border::new().width(48.0).height(72.0).corner_radius(4.0).content(picture(airing.series.poster.clone(), POSTER_WIDTH));
    let series = airing.series.clone();
    hand(
        Button::new()
            .on_click(move || show_details(&series))
            .padding(12.0)
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .horizontal_content_alignment(HorizontalAlignment::Stretch)
            .automation_name(join([Some(day.to_owned()), Some(airing.series.name.clone()), Some(detail)]))
            .content(Grid::new().column_spacing(16.0).columns([GridLength::Auto, GridLength::Star(1.0)]).children((poster, labels))),
    )
    .into()
}
