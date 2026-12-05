use hzx_mock::{MockScenario, MockServer};
use std::env;
use std::fs;

fn main() {
    let args: Vec<String> = env::args().collect();
    let scenario = if args.len() >= 3 && args[1] == "--scenario" {
        let raw = fs::read_to_string(&args[2]).expect("read scenario json");
        serde_json::from_str(&raw).expect("parse scenario json")
    } else {
        MockScenario::default()
    };

    let server = MockServer::start(scenario);
    println!("{}", server.url);
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}
