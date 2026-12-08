//! Replay file I/O and disposal stay off the engine thread.

use crossbeam_channel::{Receiver, Sender, TryRecvError, TrySendError, bounded, select, unbounded};
use sim_telemetry::recorder::RecorderError;
use sim_telemetry::{ReplayControl, ReplayUiState, SimRecPlayer, SurfaceType, TelemetrySnapshot};
use std::path::{Path, PathBuf};
use std::thread;
use tracing::warn;

struct LoadRequest {
    id: u64,
    path: PathBuf,
}

struct LoadResult {
    request: LoadRequest,
    player: Result<SimRecPlayer, RecorderError>,
}

pub(super) struct Replay {
    player: SimRecPlayer,
    loader: ReplayLoader,
    request_id: u64,
    surface: Option<SurfaceType>,
    play_on_load: bool,
}

impl Default for Replay {
    fn default() -> Self {
        Self::with_loader(|path| {
            let mut player = SimRecPlayer::default();
            // Includes both the .simrec and optional .ffb.csv reads.
            player.apply_control(ReplayControl::Load(path.to_owned()))?;
            Ok(player)
        })
    }
}

impl Replay {
    fn with_loader(
        load: impl FnMut(&Path) -> Result<SimRecPlayer, RecorderError> + Send + 'static,
    ) -> Self {
        Self {
            player: SimRecPlayer::default(),
            loader: ReplayLoader::spawn(load),
            request_id: 0,
            surface: None,
            play_on_load: true,
        }
    }

    pub fn state(&self) -> &ReplayUiState {
        &self.player.state
    }

    pub fn set_surface(&mut self, surface: Option<SurfaceType>) {
        self.surface = surface;
        self.player.set_surface(surface);
    }

    pub fn apply_control(&mut self, control: ReplayControl) -> Result<(), RecorderError> {
        match control {
            ReplayControl::Load(path) => {
                self.request_id = self.request_id.wrapping_add(1);
                self.play_on_load = true;
                self.player.state.loading_file = Some(
                    path.file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy()
                        .into_owned(),
                );
                self.player.state.load_error = None;
                let request = LoadRequest {
                    id: self.request_id,
                    path,
                };
                if self.loader.request(request).is_err() {
                    self.fail("Replay loader stopped".into());
                }
                Ok(())
            }
            control => {
                match control {
                    ReplayControl::Pause => self.play_on_load = false,
                    ReplayControl::Play => self.play_on_load = true,
                    _ => {}
                }
                self.player.apply_control(control)
            }
        }
    }

    /// Poll regardless of the active source, without waiting for disk or worker completion.
    pub fn poll_load(&mut self) {
        match self.loader.results.try_recv() {
            Ok(result) if result.request.id != self.request_id => {
                if let Ok(player) = result.player {
                    self.loader.retire(player);
                }
            }
            Ok(result) => match result.player {
                Ok(mut player) => {
                    player.set_surface(self.surface);
                    player.state.looping = self.player.state.looping;
                    player.state.playing &= self.play_on_load;
                    // Freeing hundreds of thousands of packet buffers can also stall a tick.
                    let previous = std::mem::replace(&mut self.player, player);
                    self.loader.retire(previous);
                }
                Err(error) => {
                    self.fail(format!(
                        "Cannot load {}: {error}",
                        result.request.path.display()
                    ));
                }
            },
            Err(TryRecvError::Disconnected) if self.player.state.loading_file.is_some() => {
                self.fail("Replay loader stopped".into());
            }
            Err(_) => {}
        }
    }

    pub fn step(&mut self, dt_s: f64) -> TelemetrySnapshot {
        self.player.step(dt_s)
    }

    fn fail(&mut self, error: String) {
        warn!("{error}");
        self.player.state.loading_file = None;
        self.player.state.load_error = Some(error);
    }
}

struct ReplayLoader {
    requests: Sender<LoadRequest>,
    queued_requests: Receiver<LoadRequest>,
    results: Receiver<LoadResult>,
    retired: Sender<SimRecPlayer>,
}

impl ReplayLoader {
    fn spawn(
        mut load: impl FnMut(&Path) -> Result<SimRecPlayer, RecorderError> + Send + 'static,
    ) -> Self {
        let (requests, queued_requests) = bounded::<LoadRequest>(1);
        let worker_requests = queued_requests.clone();
        let (results_tx, results) = bounded(1);
        // At most the active player and one queued result can be retired during a read.
        // An unbounded channel keeps their disposal non-blocking for the engine.
        let (retired, retired_rx) = unbounded::<SimRecPlayer>();
        thread::Builder::new()
            .name("stagepulse-replay-loader".into())
            .spawn(move || {
                loop {
                    select! {
                        recv(retired_rx) -> player => {
                            match player {
                                Ok(player) => drop(player),
                                Err(_) => break,
                            }
                        }
                        recv(worker_requests) -> request => {
                            let Ok(request) = request else { break };
                            while let Ok(player) = retired_rx.try_recv() {
                                drop(player);
                            }
                            let player = load(&request.path);
                            if results_tx.send(LoadResult { request, player }).is_err() {
                                break;
                            }
                        }
                    }
                }
            })
            .expect("spawn stagepulse-replay-loader thread");
        // Do not join this worker: an OS file read may be stalled during shutdown.
        // Dropping the channels ends it after the current read, with no device ownership.
        Self {
            requests,
            queued_requests,
            results,
            retired,
        }
    }

    fn request(&self, request: LoadRequest) -> Result<(), ()> {
        match self.requests.try_send(request) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(request)) => {
                // Only this thread produces requests; a concurrent worker can only free space.
                let _ = self.queued_requests.try_recv();
                self.requests.try_send(request).map_err(|_| ())
            }
            Err(TrySendError::Disconnected(_)) => Err(()),
        }
    }

    fn retire(&self, player: SimRecPlayer) {
        let _ = self.retired.try_send(player);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sim_telemetry::{FFB_CSV_HEADER, GameId, NGP_PACKET_SIZE, SimRecWriter};
    use std::fs;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    const TIMEOUT: Duration = Duration::from_secs(3);

    struct Recording(PathBuf);

    impl Recording {
        fn new() -> Self {
            let directory = std::env::temp_dir().join(format!(
                "stagepulse-replay-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
            ));
            fs::create_dir(&directory).unwrap();
            let path = directory.join("recording.simrec");
            let mut writer = SimRecWriter::create(&path).unwrap();
            for (steps, timestamp) in [(1u32, 0), (2, 100), (3, 200)] {
                let mut packet = [0; NGP_PACKET_SIZE];
                packet[..4].copy_from_slice(&steps.to_le_bytes());
                writer.write_frame(timestamp, &packet).unwrap();
            }
            writer.flush().unwrap();
            Self(path)
        }

        fn load(&self) -> SimRecPlayer {
            load_player(&self.0).unwrap()
        }
    }

    impl Drop for Recording {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(self.0.parent().unwrap());
        }
    }

    fn load_player(path: &Path) -> Result<SimRecPlayer, RecorderError> {
        let mut player = SimRecPlayer::default();
        player.apply_control(ReplayControl::Load(path.to_owned()))?;
        Ok(player)
    }

    fn finish_loading(replay: &mut Replay) {
        let deadline = Instant::now() + TIMEOUT;
        while replay.state().loading_file.is_some() {
            assert!(Instant::now() < deadline, "replay load did not complete");
            replay.poll_load();
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn background_load_includes_ffb_sidecar_and_allows_missing_sidecar() {
        for with_sidecar in [false, true] {
            let recording = Recording::new();
            if with_sidecar {
                let mut columns = vec!["0"; 41];
                columns[1] = "1";
                columns[37..41].copy_from_slice(&["1", "3", "5", "2"]);
                fs::write(
                    recording.0.with_extension("ffb.csv"),
                    format!("{FFB_CSV_HEADER}\n{}\n", columns.join(",")),
                )
                .unwrap();
            }
            let mut replay = Replay::default();
            replay
                .apply_control(ReplayControl::Load(recording.0.clone()))
                .unwrap();
            finish_loading(&mut replay);
            assert!(replay.state().load_error.is_none());
            assert_eq!(replay.state().loaded_file, "recording.simrec");
            assert_eq!(replay.state().frame_count, 3);
            assert_eq!(replay.state().duration_s, 0.2);
            assert!(replay.state().playing);
            let snapshot = replay.step(0.0);
            assert_eq!(snapshot.frame_counter, 1);
            assert_eq!(snapshot.game_id, GameId::ReplayFile);
            assert_eq!(
                snapshot.surface,
                if with_sidecar {
                    [
                        SurfaceType::Gravel,
                        SurfaceType::Snow,
                        SurfaceType::DirtGrass,
                        SurfaceType::Tarmac,
                    ]
                } else {
                    [SurfaceType::Tarmac; 4]
                },
            );
        }
    }

    #[test]
    fn stalled_load_keeps_ticking_and_preserves_controls_on_install() {
        let recording = Recording::new();
        let (started_tx, started) = bounded(1);
        let (release, wait) = bounded::<()>(0);
        let mut replay = Replay::with_loader(move |path| {
            started_tx.send(()).unwrap();
            let _ = wait.recv();
            load_player(path)
        });
        replay.player = recording.load();
        replay
            .apply_control(ReplayControl::Load(recording.0.clone()))
            .unwrap();
        started.recv_timeout(TIMEOUT).unwrap();

        // Polling and playback must both return while the read is explicitly stalled.
        for _ in 0..10 {
            replay.poll_load();
            assert!(replay.step(0.004).active);
        }
        assert!((replay.state().position_s - 0.04).abs() < 1e-9);
        assert!(replay.state().loading_file.is_some());
        replay.set_surface(Some(SurfaceType::Snow));
        replay.apply_control(ReplayControl::SetLoop(false)).unwrap();
        replay.apply_control(ReplayControl::Pause).unwrap();
        drop(release);
        finish_loading(&mut replay);
        assert!(!replay.state().playing);
        assert!(!replay.state().looping);
        assert_eq!(replay.state().position_s, 0.0);
        replay.apply_control(ReplayControl::Play).unwrap();
        assert_eq!(replay.step(0.0).surface, [SurfaceType::Snow; 4]);
    }

    #[test]
    fn newest_selection_wins_and_pending_reads_are_coalesced() {
        let recording = Recording::new();
        let first = recording.load();
        let latest = recording.load();
        let (started_tx, started) = bounded(2);
        let (release_first, first_wait) = bounded::<()>(0);
        let (release_latest, latest_wait) = bounded::<()>(0);
        let mut players = [first, latest].into_iter();
        let mut replay = Replay::with_loader(move |path| {
            started_tx.send(path.to_owned()).unwrap();
            let _ = if path == Path::new("first.simrec") {
                first_wait.recv()
            } else {
                assert_eq!(path, Path::new("latest.simrec"));
                latest_wait.recv()
            };
            let mut player = players.next().unwrap();
            player.state.loaded_file = path.to_string_lossy().into_owned();
            Ok(player)
        });
        replay
            .apply_control(ReplayControl::Load("first.simrec".into()))
            .unwrap();
        assert_eq!(
            started.recv_timeout(TIMEOUT).unwrap(),
            Path::new("first.simrec")
        );
        for path in ["superseded.simrec", "latest.simrec"] {
            replay
                .apply_control(ReplayControl::Load(path.into()))
                .unwrap();
        }
        drop(release_first);
        assert_eq!(
            started.recv_timeout(TIMEOUT).unwrap(),
            Path::new("latest.simrec")
        );
        replay.poll_load();
        assert!(
            replay.state().loaded_file.is_empty(),
            "stale result was installed"
        );
        assert_eq!(
            replay.state().loading_file.as_deref(),
            Some("latest.simrec")
        );
        drop(release_latest);
        finish_loading(&mut replay);
        assert_eq!(replay.state().loaded_file, "latest.simrec");
        assert!(replay.state().load_error.is_none());
    }

    #[test]
    fn failed_load_retains_previous_replay_and_retry_clears_error() {
        let recording = Recording::new();
        let missing = recording.0.with_file_name("missing.simrec");
        let invalid = recording.0.with_file_name("invalid.simrec");
        fs::write(&invalid, b"INVALID HEADER").unwrap();
        let mut replay = Replay::default();
        replay.player = recording.load();
        for path in [missing, invalid] {
            replay
                .apply_control(ReplayControl::Load(path.clone()))
                .unwrap();
            finish_loading(&mut replay);
            assert_eq!(replay.state().loaded_file, "recording.simrec");
            assert_eq!(replay.state().frame_count, 3);
            assert!(
                replay
                    .state()
                    .load_error
                    .as_ref()
                    .unwrap()
                    .contains(&path.display().to_string())
            );
            assert!(replay.step(0.004).active);
        }
        replay
            .apply_control(ReplayControl::Load(recording.0.clone()))
            .unwrap();
        assert!(replay.state().load_error.is_none());
        finish_loading(&mut replay);
        assert!(replay.state().load_error.is_none());
        assert_eq!(replay.state().position_s, 0.0);
    }

    #[test]
    fn shutdown_does_not_join_a_stalled_loader() {
        let (started_tx, started) = bounded(1);
        let (release, wait) = bounded::<()>(0);
        let (finished_tx, finished) = bounded::<()>(0);
        let mut replay = Replay::with_loader(move |_| {
            started_tx.send(()).unwrap();
            let _ = wait.recv();
            // This sender is dropped only when the loader thread exits.
            let _ = &finished_tx;
            Ok(SimRecPlayer::default())
        });
        replay
            .apply_control(ReplayControl::Load("stalled.simrec".into()))
            .unwrap();
        started.recv_timeout(TIMEOUT).unwrap();
        let (dropped_tx, dropped) = bounded(1);
        thread::spawn(move || {
            drop(replay);
            dropped_tx.send(()).unwrap();
        });
        dropped
            .recv_timeout(TIMEOUT)
            .expect("shutdown waited for file I/O");
        drop(release);
        assert_eq!(
            finished.recv_timeout(TIMEOUT),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected)
        );
    }
}
