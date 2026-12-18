use std::{
    collections::HashMap,
    sync::{Arc, Weak, mpsc},
};

use crate::{db::Store, expense::Source};

use super::{Failure, Reply, manual, media, receipts};

const CAPACITY: usize = 4;
const BUSY: &str = "Очередь распознавания заполнена. Пришлите фото чуть позже.";
pub const PENDING: &str = "Ещё распознаю ваше фото. Дождитесь черновика или отправьте /cancel.";

struct Job {
    source: Source,
    thread_id: Option<i64>,
    day: Option<String>,
    file_id: String,
}

type ResultMessage = (Weak<Job>, Result<String, &'static str>);

// Only the polling thread owns pending requests and writes to the budget.
// Dropping the last owner cancels a queued job or discards its late result.
pub struct Queue {
    pending: HashMap<(i64, i64), Arc<Job>>,
    tasks: mpsc::SyncSender<Weak<Job>>,
    results: mpsc::Receiver<ResultMessage>,
}

pub struct Worker {
    tasks: mpsc::Receiver<Weak<Job>>,
    results: mpsc::Sender<ResultMessage>,
}

pub fn channel() -> (Queue, Worker) {
    let (sender, tasks) = mpsc::sync_channel(CAPACITY);
    let (results, receiver) = mpsc::channel();
    (
        Queue {
            pending: HashMap::new(),
            tasks: sender,
            results: receiver,
        },
        Worker { tasks, results },
    )
}

impl Worker {
    pub fn run(self, download: impl Fn(&str) -> Result<Vec<u8>, &'static str>) {
        for task in self.tasks {
            let Some(job) = task.upgrade() else { continue };
            let bytes = download(&job.file_id);
            drop(job);
            if task.strong_count() == 0 {
                continue;
            }
            let text = bytes.and_then(|data| media::extract(&data, media::Kind::Photo));
            if self.results.send((task, text)).is_err() {
                break;
            }
        }
    }
}

impl Queue {
    pub fn pending(&self, source: &Source) -> bool {
        self.pending.contains_key(&(source.chat, source.author))
    }

    pub fn timeout(&self) -> u8 {
        if self.pending.is_empty() { 30 } else { 1 }
    }

    pub fn cancel(&mut self, source: &Source) {
        self.pending.remove(&(source.chat, source.author));
    }

    pub fn cancel_chat(&mut self, chat: i64) {
        self.pending.retain(|(id, _), _| *id != chat);
    }

    pub fn submit(
        &mut self,
        source: Source,
        thread_id: Option<i64>,
        file_id: &str,
        day: Option<String>,
    ) -> &'static str {
        let key = (source.chat, source.author);
        if self.pending(&source) {
            return PENDING;
        }
        if self.pending.len() >= CAPACITY {
            return BUSY;
        }
        let job = Arc::new(Job {
            source,
            thread_id,
            file_id: file_id.to_owned(),
            day,
        });
        if self.tasks.try_send(Arc::downgrade(&job)).is_err() {
            return BUSY;
        }
        self.pending.insert(key, job);
        "Распознаю фото чека. Пришлю черновик для проверки. Отменить — /cancel."
    }

    pub fn ready(
        &mut self,
        store: &mut Store,
        member: impl Fn(i64, i64) -> Result<bool, Failure>,
    ) -> Result<Option<Reply>, Failure> {
        while let Ok((task, result)) = self.results.try_recv() {
            let Some(job) = task.upgrade() else { continue };
            let key = (job.source.chat, job.source.author);
            self.pending.remove(&key);
            let Some(Job {
                source,
                thread_id,
                day,
                ..
            }) = Arc::into_inner(job)
            else {
                continue;
            };
            if source.chat < 0 && !member(source.chat, source.author)? {
                continue;
            }
            let Some(mut db) = store.budget(source.chat).map_err(|_| Failure::Storage)? else {
                continue;
            };
            let mut reply = Reply {
                chat_id: source.chat,
                thread_id,
                text: String::new(),
                markup: None,
            };
            let command = match result {
                Ok(text) => receipts::parse(&text, "фото", day),
                Err(reason) => manual::Command::Invalid(reason),
            };
            manual::render(&mut db, command, source, &mut reply).map_err(|_| Failure::Storage)?;
            return Ok(Some(reply));
        }
        Ok(None)
    }
}

#[cfg(test)]
impl Worker {
    pub fn simulate(&self, expected_file: &str, text: &str) {
        let task = self.tasks.try_recv().unwrap();
        assert_eq!(task.upgrade().unwrap().file_id, expected_file);
        self.results.send((task, Ok(text.into()))).unwrap();
    }
}
