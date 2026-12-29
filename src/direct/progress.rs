use super::client::{Library, failure, invalid};
use crate::trunk::Error;
use serde_json::{Value, json};
use tokio::task::JoinHandle;

pub(super) struct Progress {
    lib: Library,
    path: String,
    item: String,
    expected: Option<f64>,
    published: Option<JoinHandle<Result<f64, Error>>>,
    duration: f64,
    pub listened: f64,
    /// Taken for each write, so a listening report and this session never write at once.
    writer: super::listening::Turn,
}
impl Progress {
    pub fn new(lib: &Library, path: String, item: &str, expected: Option<f64>, opened: &Value) -> Result<Self, Error> {
        let duration = opened["duration"].as_f64().filter(|n| *n > 0.0).ok_or_else(invalid)?;
        Ok(Self { lib: lib.clone(), path, item: item.into(), expected, published: None, duration, listened: 0.0, writer: Default::default() })
    }
    pub fn taking_turns(mut self, writer: super::listening::Turn) -> Self {
        self.writer = writer;
        self
    }
    async fn collect(&mut self) -> Result<(), Error> {
        if let Some(sent) = self.published.take() {
            self.expected = Some(sent.await.map_err(|_| failure())??);
        }
        Ok(())
    }
    pub async fn update(&mut self, position: f64) -> Result<(), Error> {
        if self.published.as_ref().is_some_and(|sent| sent.is_finished()) {
            self.collect().await?;
        }
        if self.listened < 10.0 || self.published.is_some() {
            return Ok(());
        }
        let lib = self.lib.clone();
        let item = self.item.clone();
        let expected = self.expected;
        let path = format!("{}/sync", self.path);
        let body = json!({"currentTime":position,"timeListened":std::mem::take(&mut self.listened),"duration":self.duration});
        let writer = self.writer.clone();
        self.published = Some(tokio::spawn(async move {
            let _turn = writer.lock().await;
            current(&lib, &item, expected).await?;
            lib.call(&path, Some(&body)).await?;
            Ok(position)
        }));
        Ok(())
    }
    pub async fn close(mut self, position: f64, success: bool) -> Result<(), Error> {
        let result = self.collect().await;
        let writer = self.writer.clone();
        let _turn = writer.lock().await;
        let checked = if success && result.is_ok() { current(&self.lib, &self.item, self.expected).await } else { result };
        let body = if success && checked.is_ok() { json!({"currentTime":position,"timeListened":self.listened,"duration":self.duration}) } else { json!({}) };
        self.lib.call(&format!("{}/close", self.path), Some(&body)).await?;
        checked
    }
}
async fn current(lib: &Library, item: &str, expected: Option<f64>) -> Result<(), Error> {
    match (expected, lib.bookmark(item).await?) {
        (None, None) => Ok(()),
        (Some(a), Some(b)) if (a - b).abs() < 0.01 => Ok(()),
        _ => Err(Error::Cannot("Progress changed on another player. Pull the address again to resume.".into())),
    }
}
