#[path = "../../ns-src/crates/nsh-nshs/tests/common/mod.rs"]
mod upstream;
use nsh_core::{
    JsonValue,
    access::{Access, Capabilities},
    host_channel::HostBridge,
};
use nsh_nshs::{
    App, Options,
    hot::{Build, Builder},
};
use serde_json::json;
use std::{fs, path::Path, rc::Rc, sync::Arc, time::Instant};
use upstream::Ui;

struct OnlyEvents;
impl HostBridge for OnlyEvents {
    fn params(&self) -> JsonValue {
        json!({})
    }
    fn call(&self, _: u64, _: &str, _: JsonValue) -> Result<(), String> {
        Err("no calls".into())
    }
    fn post(&self, _: &str, _: JsonValue) {
        panic!("no posts")
    }
}
fn frame(tag: &str, ui: &Ui) {
    assert!(ui.errors.borrow().is_empty(), "{:?}", ui.errors.borrow());
    let (caption, has_new_action) = match tag {
        "before" => ("all 2 · a · a · local 0", false),
        "clicked" => ("all 2 · b · b · local 1", false),
        "updated" => ("regressions 1 · hidden · b · local 0", true),
        "new input" => ("regressions 1 · b · b · local 0", true),
        "new action" => ("regressions 1 · hidden · a · local 0", true),
        "source restored" => ("all 2 · a · a · local 0", false),
        _ => panic!("unexpected step"),
    };
    println!("{tag} {:?}", ui.texts());
    let mut expected = vec!["Select b", caption];
    if has_new_action {
        expected.push("Select a");
    }
    assert_eq!(ui.texts(), expected);
}
fn main() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("scratch");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("App.tsx");
    let a = include_str!("../seed.tsx");
    fs::write(&path, a).unwrap();
    let regs = [nsh_base::registry()];
    let mut builder = Builder::new(path.to_str().unwrap(), &regs, None);
    let start = Instant::now();
    let Build::Start(pkg) = builder.build().unwrap() else {
        panic!("start")
    };
    let opt = Options {
        ui_sets: &regs,
        access: Arc::new(Access {
            declared: Capabilities::default(),
            granted: Some(Capabilities::default()),
        }),
        host: Some(Rc::new(OnlyEvents)),
        ..Default::default()
    };
    let mut ui = Ui::with(opt, |o| App::start_package(&pkg, o));
    let cold = start.elapsed();
    ui.app.host_event(
        "observed",
        json!([{"id":"a","delta":3},{"id":"b","delta":0},{"id":"c","delta":-4}]),
    );
    ui.drain();
    frame("before", &ui);
    ui.press("Select b");
    frame("clicked", &ui);
    let b = a
        .replace("r.delta >= 0", "r.delta > 0")
        .replace("all ${", "regressions ${")
        .replace(
            "</View>",
            "<Text onPress={() => selected.set(\"a\")}>Select a</Text></View>",
        );
    let run = |builder: &mut Builder, ui: &mut Ui, next: &str| {
        fs::write(&path, next).unwrap();
        let begin = Instant::now();
        let Build::Update(pkg) = builder.build().unwrap() else {
            panic!("no update")
        };
        assert!(ui.app.replace(&pkg).unwrap());
        ui.drain();
        begin.elapsed()
    };
    let warm = run(&mut builder, &mut ui, &b);
    frame("updated", &ui);
    println!("debug build + first ops {cold:?}, rebuild + replacement + ops {warm:?}");
    ui.app.host_event(
        "observed",
        json!([{"id":"b","delta":1},{"id":"a","delta":0},{"id":"c","delta":-4}]),
    );
    ui.drain();
    frame("new input", &ui);
    ui.press("Select a");
    frame("new action", &ui);
    run(&mut builder, &mut ui, a);
    frame("source restored", &ui);
    fs::remove_file(&path).unwrap();
}
