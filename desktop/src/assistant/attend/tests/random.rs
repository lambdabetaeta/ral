//! Random conversations: whatever is asked, and whenever, each word is read once, in the order
//! typed, or comes back; and each job is settled before the next begins.

use super::*;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Instant;

struct Dice(u64);

impl Dice {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % n
    }

    fn nap(&mut self, most: u64) -> Duration {
        Duration::from_micros(self.below(most))
    }
}

/// More than a conversation asks for, some of which take a while.
fn replies(dice: &mut Dice) -> Script {
    (0..200).fold(Script::new(), |script, _| {
        let nap = dice.nap(3000);
        let text = ["a line\n", "done", "done"][usize::try_from(dice.below(3)).unwrap()];
        script.then(match dice.below(4) {
            0 => call("return $[5]"),
            _ => Reply::text(&text.repeat(90)).meanwhile(move || thread::sleep(nap)),
        })
    })
}

/// What the user sees.
#[derive(Default)]
struct Shown {
    ready: bool,
    job: Option<JobId>,
    queue: usize,
    changes: usize,
}

/// Asks at random, and `End` at once if `hasty`, else when nothing is left to do. How many words
/// were said, or `Err` if the conversation stalled.
fn user(
    mut dice: Dice,
    page: &Asker,
    shown: &Mutex<Shown>,
    extras: &[TempDir],
    hasty: bool,
) -> Result<u32, u32> {
    let (mut said, mut added) = (0, 0);
    for _ in 0..15 + dice.below(25) {
        match dice.below(12) {
            0..=5 => {
                said += 1;
                ask(page, say(&format!("w{said}")));
            }
            6 => ask(page, Ask::Recall),
            7 | 8 => {
                let job = shown.lock().unwrap().job;
                if let Some(job) = job {
                    ask(page, Ask::Stop(job));
                }
            }
            9 if added < extras.len() => {
                ask(page, add(added as u64, &extras[added]));
                added += 1;
            }
            10 => ask(page, Ask::Rewind(1 + dice.below(3))),
            11 => ask(page, switch("another-model")),
            _ => {}
        }
        thread::sleep(dice.nap(5000));
    }
    let idle = |shown: &Shown| {
        shown.ready && shown.job.is_none() && shown.queue == 0 && shown.changes == added
    };
    let began = Instant::now();
    let mut stalled = false;
    // Some asks may still be on their way when nothing seems left.
    let mut quiet = 0;
    while !hasty && !stalled && quiet < 5 {
        thread::sleep(Duration::from_millis(5));
        quiet = if idle(&shown.lock().unwrap()) {
            quiet + 1
        } else {
            0
        };
        stalled = began.elapsed() > Duration::from_secs(20);
    }
    ask(page, Ask::End);
    if stalled { Err(said) } else { Ok(said) }
}

/// The numbers of the words in the user's prompts of `log`, in order.
fn read(log: &str) -> Vec<u32> {
    fn texts(value: &Value, prompt: bool, out: &mut String) {
        match value {
            Value::Object(map) => map.iter().for_each(|(key, value)| match value {
                Value::String(text) if prompt && key == "text" => {
                    out.push(' ');
                    out.push_str(text);
                }
                _ => texts(
                    value,
                    prompt || key == "user_prompt" || key == "steering",
                    out,
                ),
            }),
            Value::Array(all) => all.iter().for_each(|value| texts(value, prompt, out)),
            _ => {}
        }
    }
    let mut out = String::new();
    for line in log.lines() {
        texts(&serde_json::from_str(line).unwrap(), false, &mut out);
    }
    numbers(&out)
}

fn numbers(text: &str) -> Vec<u32> {
    (text.split(|c: char| !c.is_alphanumeric()))
        .filter_map(|word| word.strip_prefix('w')?.parse().ok())
        .collect()
}

#[test]
fn whatever_is_asked_each_word_is_read_once_or_comes_back() {
    let runs = std::env::var("RANDOM_RUNS").map_or(20, |runs| runs.parse().unwrap());
    for seed in 1..=runs {
        let mut dice = Dice(seed * 0x9E37_79B9 + 1);
        let mut play = play(replies(&mut dice));
        play.spare = (0..3).map(|_| replies(&mut dice)).collect();
        let extras: Vec<_> = (0..4).map(|_| workshop("attend-random-extra")).collect();
        let shown = Arc::new(Mutex::new(Shown::default()));
        let (seen, hasty) = (Arc::clone(&shown), seed % 3 == 0);
        let (to, from) = mpsc::channel::<Asker>();
        let asking =
            thread::spawn(move || user(dice, &from.recv().unwrap(), &seen, &extras, hasty));
        let mut to = Some(to);
        let out = play.run("attend-random", |update, page| {
            if let Some(to) = to.take() {
                to.send(page.clone()).unwrap();
            }
            let mut shown = shown.lock().unwrap();
            match update["type"].as_str().unwrap() {
                "opening" => shown.ready = true,
                "job_began" => shown.job = Some(job(update)),
                "job_done" => shown.job = None,
                "queue" => shown.queue = update["messages"].as_array().unwrap().len(),
                "folder_changed" => shown.changes += 1,
                _ => {}
            }
        });
        let said = asking.join().unwrap();
        let read = read(&out.log);
        let backs = out
            .backs()
            .into_iter()
            .flat_map(|texts| serde_json::from_value::<Vec<String>>(texts).unwrap());
        let back = numbers(&backs.collect::<Vec<_>>().join(" "));
        let why = format!("seed {seed}, said {said:?}, read {read:?}, back {back:?}");
        assert!(said.is_ok(), "it stalled: {why}");
        assert!(read.is_sorted(), "read out of order: {why}");
        let jobs = out.kinds(&["job_began", "job_done"]);
        let settled = jobs
            .chunks(2)
            .all(|two| two[0] == "job_began" && two.get(1) != Some(&"job_began"));
        assert!(settled, "a job began before the last was settled: {why}");
        let mut times = BTreeMap::from_iter((1..=said.unwrap()).map(|word| (word, 0)));
        for word in read.into_iter().chain(back) {
            *times.get_mut(&word).unwrap() += 1;
        }
        assert!(
            times.values().all(|&times| times == 1),
            "lost or doubled: {times:?}, {why}"
        );
    }
}
