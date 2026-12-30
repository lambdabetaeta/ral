//! Random conversations: whatever is asked, and whenever, each word is read once, in the order
//! typed, or comes back, unless it waits where it was left; and each job is settled before the
//! next begins.

use super::*;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Instant;

struct SeededRng(u64);

impl SeededRng {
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
fn replies(dice: &mut SeededRng) -> Script {
    (0..200).fold(Script::new(), |script, _| {
        let nap = dice.nap(3000);
        let text = ["a line\n", "done", "done"][usize::try_from(dice.below(3)).unwrap()];
        script.then(match dice.below(4) {
            0 => call("return $[5]"),
            _ => Reply::text(&text.repeat(90)).meanwhile(move || thread::sleep(nap)),
        })
    })
}

/// Updates visible on the page.
#[derive(Default)]
struct Shown {
    ready: bool,
    job: Option<JobId>,
    queue: usize,
    changes: usize,
}

/// Asks at random, and `last` at once if `hasty`, else when nothing is left to do. How many words
/// were said, or `Err` if the conversation stalled.
fn user(
    mut dice: SeededRng,
    page: &Asker,
    shown: &Mutex<Shown>,
    extras: &[TempDir],
    hasty: bool,
    last: Request,
) -> Result<u32, u32> {
    let (mut said, mut added) = (0, 0);
    for _ in 0..15 + dice.below(25) {
        match dice.below(12) {
            0..=5 => {
                said += 1;
                ask(page, send(&format!("w{said}")));
            }
            6 => ask(page, Request::Recall),
            7 | 8 => {
                let job = shown.lock().unwrap().job;
                if let Some(job) = job {
                    ask(page, Request::Stop(job));
                }
            }
            9 if added < extras.len() => {
                ask(page, add(added as u64, &extras[added]));
                added += 1;
            }
            10 => ask(page, Request::Rewind(1 + dice.below(3))),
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
    ask(page, last);
    if stalled { Err(said) } else { Ok(said) }
}

/// The numbers of the words in the rows of `log` that are one of `kinds`, in order.
fn words(log: &str, kinds: &[&str]) -> Vec<u32> {
    fn texts(value: &Value, kinds: &[&str], prompt: bool, out: &mut String) {
        match value {
            Value::Object(map) => map.iter().for_each(|(key, value)| match value {
                Value::String(text) if prompt && key == "text" => {
                    out.push(' ');
                    out.push_str(text);
                }
                _ => texts(value, kinds, prompt || kinds.contains(&key.as_str()), out),
            }),
            Value::Array(all) => {
                for value in all {
                    texts(value, kinds, prompt, out);
                }
            }
            _ => {}
        }
    }
    let mut out = String::new();
    for line in log.lines() {
        texts(&serde_json::from_str(line).unwrap(), kinds, false, &mut out);
    }
    numbers(&out)
}

fn numbers(text: &str) -> Vec<u32> {
    (text.split(|c: char| !c.is_alphanumeric()))
        .filter_map(|word| word.strip_prefix('w')?.parse().ok())
        .collect()
}

/// The words of one `back`.
fn returned(back: &Value) -> impl Iterator<Item = u32> {
    let texts = back["messages"].as_array().unwrap().iter();
    texts.flat_map(|text| numbers(text["text"].as_str().unwrap()))
}

/// The words that came back, first those that the agent has surely not read, then the others. One
/// that a rewind gave back, right after saying so, is counted where it was `read`.
fn words_back(out: &Outcome, read: &[u32]) -> [Vec<u32>; 2] {
    let rewound: Vec<u32> = (out.updates.windows(2))
        .filter(|two| two[0].to_string().contains("\"rewind\"") && two[1]["type"] == "back")
        .flat_map(|two| returned(&two[1]))
        .filter(|word| read.contains(word))
        .collect();
    [false, true].map(|unsure| {
        let backs = out.of("back").into_iter();
        let backs = backs.filter(|back| (back["why"] == driver::UNSURE) == unsure);
        (backs.flat_map(returned))
            .filter(|word| !rewound.contains(word))
            .collect()
    })
}

#[test]
fn whatever_is_asked_each_word_is_read_once_or_comes_back() {
    let runs = std::env::var("RANDOM_RUNS").map_or(20, |runs| runs.parse().unwrap());
    for seed in 1..=runs {
        let mut dice = SeededRng(seed * 0x9E37_79B9 + 1);
        let mut scenario = scenario(replies(&mut dice));
        scenario.spare = (0..3).map(|_| replies(&mut dice)).collect();
        let extras: Vec<_> = (0..4).map(|_| workshop("attend-random-extra")).collect();
        let shown = Arc::new(Mutex::new(Shown::default()));
        let (seen, hasty) = (Arc::clone(&shown), seed % 3 == 0);
        let (to, from) = mpsc::channel::<Asker>();
        let leaves = seed % 2 == 0;
        let asking = thread::spawn(move || {
            let last = if leaves { Request::Leave } else { Request::End };
            user(dice, &from.recv().unwrap(), &seen, &extras, hasty, last)
        });
        let mut to = Some(to);
        let out = scenario.run("attend-random", |update, page| {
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
        let read = words(&out.log, &["user_prompt", "steering"]);
        let back = words_back(&out, &read).concat();
        let why = format!("seed {seed}, said {said:?}, read {read:?}, back {back:?}");
        assert!(said.is_ok(), "it stalled: {why}");
        assert!(read.is_sorted(), "read out of order: {why}");
        let jobs = out.kinds(&["job_began", "job_done"]);
        let settled = jobs
            .chunks(2)
            .all(|two| two[0] == "job_began" && two.get(1) != Some(&"job_began"));
        assert!(settled, "a job began before the last was settled: {why}");
        let mut times = BTreeMap::from_iter((1..=said.unwrap()).map(|word| (word, 0)));
        for word in read.iter().copied().chain(back) {
            *times.get_mut(&word).unwrap() += 1;
        }
        // What waits in the log is read when that is opened again. Recall withdraws it all.
        let lines: Vec<_> = out.log.lines().collect();
        let taken = |line: &&str| line.contains("\"withdrawn\":{");
        let since = lines.iter().rposition(taken).map_or(0, |at| at + 1);
        for word in words(&lines[since..].join("\n"), &["posted"]) {
            if !read.contains(&word) {
                *times.get_mut(&word).unwrap() += 1;
            }
        }
        assert!(
            times.values().all(|&times| times == 1),
            "lost or doubled: {times:?}, {why}"
        );
    }
}

/// Of words that came back as in doubt some may be in the log too, but none is nowhere.
#[test]
fn whatever_line_the_link_is_cut_after_no_word_is_lost_or_doubled_unsaid() {
    let runs = std::env::var("RANDOM_RUNS").map_or(20, |runs| runs.parse().unwrap());
    for seed in 1..=runs {
        let mut dice = SeededRng(seed * 0x9E37_79B9 + 1);
        let mut scenario = scenario(replies(&mut dice));
        let mut left = 10 + dice.below(120);
        let (far, _) = Far::until(move |_| {
            left -= 1;
            left == 0
        });
        scenario.far = Some(far);
        let (to, from) = mpsc::channel::<Asker>();
        let shown = Arc::new(Mutex::new(Shown::default()));
        let seen = Arc::clone(&shown);
        let asking = thread::spawn(move || {
            let page = from.recv().unwrap();
            user(dice, &page, &seen, &[], true, Request::Leave).unwrap()
        });
        let mut to = Some(to);
        let out = scenario.run("attend-random-cut", |update, page| {
            if let Some(to) = to.take() {
                to.send(page.clone()).unwrap();
            }
            match update["type"].as_str().unwrap() {
                "job_began" => shown.lock().unwrap().job = Some(job(update)),
                "job_done" => shown.lock().unwrap().job = None,
                _ => {}
            }
        });
        let said = asking.join().unwrap();
        // What a Recall or a Stop withdrew is read by nobody.
        let withdrawn = out.log.rfind("\"withdrawn\":{").unwrap_or(0);
        let mut found = words(&out.log, &["user_prompt", "steering"]);
        let [unread, unsure] = words_back(&out, &found);
        let since = out.log[withdrawn..]
            .find('\n')
            .map_or(0, |end| withdrawn + end + 1);
        found.extend(words(&out.log[since..], &["posted"]));
        let wrong: Vec<_> = (1..=said)
            .filter(|word| unread.contains(word) == found.contains(word) && !unsure.contains(word))
            .collect();
        assert!(
            wrong.is_empty(),
            "seed {seed}, lost or doubled: {wrong:?} of {said}, {:?}\n{}",
            out.updates,
            out.log
        );
    }
}
