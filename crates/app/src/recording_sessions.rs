use crate::recorder::Phase;
use screencraft_control::{Reply, Responder, Snapshot};
use screencraft_engine::Finished;
use std::collections::HashMap;

/// Owned by the UI thread, alongside the recorder. IDs become visible at the first frame.
#[derive(Default)]
pub(crate) struct Sessions {
    current: Option<String>,
    finishing_ms: u64,
    start_waiters: Vec<Responder>,
    stop_waiters: Vec<Responder>,
    // Keep every terminal result for this app instance, including manual stops and discards.
    history: HashMap<String, Reply>,
}

impl Sessions {
    pub fn status(&self, phase: Phase, elapsed_ms: f64) -> Snapshot {
        let state = match phase {
            Phase::Idle => "idle",
            Phase::Countdown => "countdown",
            Phase::Starting => "starting",
            Phase::Recording | Phase::Confirm => "recording",
            Phase::Finishing => "finishing",
        };
        Snapshot {
            state,
            recording_id: self.current.clone(),
            duration_ms: if phase == Phase::Finishing {
                self.finishing_ms
            } else {
                elapsed_ms as u64
            },
            project_path: None,
            screen_path: None,
            control: None,
        }
    }

    pub fn wait_for_start(&mut self, send: Responder) {
        self.start_waiters.push(send);
    }

    pub fn started(&mut self, elapsed_ms: f64) {
        self.current = Some(uuid::Uuid::new_v4().to_string());
        let reply = Reply::Ok(self.status(Phase::Recording, elapsed_ms));
        respond(&mut self.start_waiters, &reply);
    }

    pub fn start_failed(&mut self, error: &str) {
        respond(&mut self.start_waiters, &Reply::Error(error.into()));
    }

    /// Only a match against the live session can reach the GUI's Stop handler.
    pub fn request_stop(&mut self, id: &str, send: Responder) -> bool {
        if self.current.as_deref() == Some(id) {
            self.stop_waiters.push(send);
            return true;
        }
        let reply = self.history.get(id).cloned().unwrap_or_else(|| {
            Reply::Error("Unknown recording ID in this ScreenCraft instance".into())
        });
        let _ = send.send(reply);
        false
    }

    pub fn finishing(&mut self, elapsed_ms: f64) {
        self.finishing_ms = elapsed_ms as u64;
    }

    pub fn stopped(&mut self, result: &Result<Finished, String>, discard: bool) {
        let Some(id) = self.current.take() else {
            return;
        };
        let reply = match result {
            Err(error) => Reply::Error(error.clone()),
            Ok(_) if discard => Reply::Error("The recording was discarded in ScreenCraft".into()),
            Ok(f) => match std::path::absolute(&f.package.dir) {
                Ok(project_path) => Reply::Ok(Snapshot {
                    state: "saved",
                    recording_id: Some(id.clone()),
                    duration_ms: f.duration_ms as u64,
                    screen_path: Some(project_path.join(&f.project.media.screen)),
                    project_path: Some(project_path),
                    control: None,
                }),
                Err(error) => Reply::Error(format!("Cannot resolve saved recording path: {error}")),
            },
        };
        respond(&mut self.stop_waiters, &reply);
        self.history.insert(id, reply);
    }
}

fn respond(waiters: &mut Vec<Responder>, reply: &Reply) {
    for waiter in waiters.drain(..) {
        let _ = waiter.send(reply.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use screencraft_core::project::{Media, Project};
    use screencraft_engine::Package;
    use tokio::sync::oneshot;

    #[test]
    fn manual_stop_remains_addressable_while_the_next_session_records() {
        let mut sessions = Sessions::default();
        let (send, mut start) = oneshot::channel();
        sessions.wait_for_start(send);
        assert!(start.try_recv().is_err());
        sessions.started(12.0);
        let Reply::Ok(first) = start.try_recv().unwrap() else {
            panic!("start failed")
        };
        let first = first.recording_id.unwrap();
        let package = Package::open(std::env::temp_dir().join("manual.screencraft"));
        let path = package.dir.clone();
        let finished = Finished {
            package,
            project: Project::from_recording("manual", Media::default()),
            duration_ms: 1250.0,
            frames: 38,
            encoder: "test".into(),
        };
        sessions.stopped(&Ok(finished), false); // UI Stop, with no waiting MCP client.
        sessions.started(0.0);
        let next = sessions
            .status(Phase::Recording, 10.0)
            .recording_id
            .unwrap();
        assert_ne!(first, next);
        let (send, mut previous) = oneshot::channel();
        assert!(!sessions.request_stop(&first, send));
        let Reply::Ok(saved) = previous.try_recv().unwrap() else {
            panic!("saved result missing")
        };
        assert_eq!(saved.project_path.as_ref(), Some(&path));
        assert_eq!(saved.screen_path, Some(path.join("screen.mp4")));
        assert_eq!(saved.duration_ms, 1250);
        assert_eq!(sessions.current.as_ref(), Some(&next));
        let (send, mut pending) = oneshot::channel();
        assert!(sessions.request_stop(&next, send));
        assert!(pending.try_recv().is_err());
        sessions.stopped(&Err("disk full".into()), false);
        assert!(matches!(pending.try_recv(), Ok(Reply::Error(e)) if e == "disk full"));
    }

    #[test]
    fn cancelled_countdown_answers_all_start_callers() {
        let mut sessions = Sessions::default();
        let (one, mut first) = oneshot::channel();
        let (two, mut second) = oneshot::channel();
        sessions.wait_for_start(one);
        sessions.wait_for_start(two);
        sessions.start_failed("cancelled");
        for result in [first.try_recv(), second.try_recv()] {
            assert!(matches!(result, Ok(Reply::Error(e)) if e == "cancelled"));
        }
        assert!(sessions.current.is_none());
    }
}
