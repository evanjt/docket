//! How long the screen takes to read and draw each page of one project, against a running server.
//!
//!     DOCKET_SERVER=http://127.0.0.1:PORT DOCKET_KEY=KEY \
//!         cargo run --release -p docket-tui --example page-time -- OWNER/REPO [RUNS]
//!
//! Prints one line per step: wall milliseconds of each run, then the median. A read step is the
//! page's whole load as the screen makes it; a draw step is one frame on a 200 by 60 test terminal,
//! first with the document built, then from its cache.

use std::time::Instant;

use docket_client::{Api, Config};
use docket_tui::app::App;
use docket_tui::doc::{Listing, Route, Target};
use docket_tui::page::{Page, Plans};
use docket_tui::source::Http;
use docket_tui::view;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn report(name: &str, mut runs: Vec<f64>) {
    runs.sort_by(f64::total_cmp);
    let median = runs[runs.len() / 2];
    let shown: Vec<String> = runs.iter().map(|r| format!("{r:.1}")).collect();
    println!(
        "{name:<26} median {median:>8.1} ms   runs {}",
        shown.join(" ")
    );
}

fn main() {
    let mut args = std::env::args().skip(1);
    let slug = args.next().expect("OWNER/REPO");
    let runs: usize = args.next().map_or(5, |n| n.parse().expect("RUNS"));
    let config = Config::load().expect("DOCKET_SERVER and DOCKET_KEY");
    let api = || Api::new(&config).expect("client");
    let mut terminal = Terminal::new(TestBackend::new(200, 60)).expect("terminal");

    let (mut home, mut project, mut reload) = (Vec::new(), Vec::new(), Vec::new());
    let (mut built, mut cached) = (Vec::new(), Vec::new());
    let (mut browser, mut plans, mut back) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..runs {
        let t = Instant::now();
        let mut app = App::new(Http(api()));
        home.push(ms(t));

        let t = Instant::now();
        app.open(Target::Project(slug.clone()));
        project.push(ms(t));

        let t = Instant::now();
        terminal.draw(|f| view::draw(&mut app, f)).expect("draw");
        built.push(ms(t));
        let t = Instant::now();
        terminal.draw(|f| view::draw(&mut app, f)).expect("draw");
        cached.push(ms(t));

        let t = Instant::now();
        app.changed();
        terminal.draw(|f| view::draw(&mut app, f)).expect("draw");
        reload.push(ms(t));

        let t = Instant::now();
        app.open(Target::List(Listing::Route(Route::Next)));
        terminal.draw(|f| view::draw(&mut app, f)).expect("draw");
        browser.push(ms(t));

        let t = Instant::now();
        app.go_back();
        terminal.draw(|f| view::draw(&mut app, f)).expect("draw");
        back.push(ms(t));

        let t = Instant::now();
        app.go(Page::Plans(Plans::new(slug.clone())));
        terminal.draw(|f| view::draw(&mut app, f)).expect("draw");
        plans.push(ms(t));
        if let Some(e) = &app.flash {
            eprintln!("flash: {e}");
        }
    }
    report("home read", home);
    report("project read", project);
    report("project draw, built", built);
    report("project draw, cached", cached);
    report("project change, read+draw", reload);
    report("next 100 open+draw", browser);
    report("back to project+draw", back);
    report("plans open+draw", plans);
}
