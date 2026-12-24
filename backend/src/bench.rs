//! The pretend workbench behind `--simulate`: a camera, a laser, and either a part with
//! stickers or a plate of scrap.

use crate::camera::{publish, Frames};
use crate::lock;
use art::Design;
use laser::sim::SharedBench;
use scene::Scene;
use shared::{Bench, Point, TagPlacement, WorkspaceMode};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FRAME: Duration = Duration::from_millis(100);
const STICKER_MM: f64 = 8.0;

/// What is not under the camera at the moment, and where it lay.
struct Shelf {
    /// What the bench is set up for.
    mode: WorkspaceMode,
    scene: Scene,
    state: Bench,
}

#[derive(Clone)]
pub struct Workbench {
    pub board: SharedBench,
    /// What lies under the camera. When locking several, this comes first, then the state,
    /// then the shelf.
    pub scene: Arc<Mutex<Scene>>,
    state: Arc<Mutex<Bench>>,
    shelf: Arc<Mutex<Shelf>>,
}

fn stickers(w: f64, h: f64) -> Vec<TagPlacement> {
    [
        (22.0, 9.0),
        (w - 22.0, 9.0),
        (w - 22.0, h - 9.0),
        (22.0, h - 9.0),
    ]
    .iter()
    .zip(0..)
    .map(|(&(x, y), id)| {
        let r = STICKER_MM / 2.0;
        TagPlacement {
            id,
            corners: [(-r, -r), (r, -r), (r, r), (-r, r)].map(|(u, v)| Point::new(x + u, y + v)),
        }
    })
    .collect()
}

fn lying(centre: Point, angle: f64) -> Bench {
    Bench {
        centre,
        angle,
        hand: false,
        door_open: false,
        pedal_down: false,
    }
}

impl Workbench {
    /// Starts out with a part for the shots.
    pub fn new() -> Self {
        let board = SharedBench::default();
        let part = Scene::new(120.0, 80.0, Vec::new(), Vec::new(), board.clone());
        Self {
            scene: Arc::new(Mutex::new(part)),
            state: Arc::new(Mutex::new(lying(Point::new(-30.0, 40.0), 0.05))),
            shelf: Arc::new(Mutex::new(Shelf {
                mode: WorkspaceMode::Shots,
                scene: Scene::scrap(board.clone()),
                state: lying(Point::default(), 0.0),
            })),
            board,
        }
    }

    /// Lays out what this mode works on, and puts the other away with its marks.
    pub fn show(&self, mode: WorkspaceMode) {
        let mut scene = lock(&self.scene);
        let mut state = lock(&self.state);
        let mut shelf = lock(&self.shelf);
        if shelf.mode == mode {
            return;
        }
        shelf.mode = mode;
        scene.set(*state);
        std::mem::swap(&mut *scene, &mut shelf.scene);
        std::mem::swap(&mut *state, &mut shelf.state);
        // The door, the pedal and the hand stay as they are.
        *state = Bench {
            centre: state.centre,
            angle: state.angle,
            ..shelf.state
        };
        scene.bring_back();
        scene.set(*state);
    }

    /// Makes a blank part for this design, for the shots.
    pub fn place(&self, design: &Design) {
        let (w, h) = (design.width, design.height);
        let reference = design.reference.clone();
        let part = Scene::new(w, h, reference, stickers(w, h), self.board.clone());
        let mut scene = lock(&self.scene);
        let state = lock(&self.state);
        let mut shelf = lock(&self.shelf);
        if shelf.mode == WorkspaceMode::Shots {
            *scene = part;
            scene.set(*state);
        } else {
            shelf.scene = part;
        }
    }

    /// Takes away every mark, as if there were fresh material.
    pub fn clear(&self) {
        lock(&self.scene).clear_marks();
    }

    pub fn state(&self) -> Bench {
        *lock(&self.state)
    }

    /// Shows in the next picture. Drawing one takes too long to wait for here.
    pub fn set(&self, bench: Bench) {
        let mut state = lock(&self.state);
        *state = bench;
        let mut board = self.board.lock();
        board.door_open = bench.door_open;
        board.pedal_down = bench.pedal_down;
    }

    /// Draws pictures for as long as anyone else has this workbench.
    pub fn run(self, frames: Frames) {
        while Arc::strong_count(&self.state) > 1 {
            let started = Instant::now();
            let jpeg = {
                let mut scene = lock(&self.scene);
                scene.set(*lock(&self.state));
                scene.render()
            };
            publish(&frames, jpeg);
            std::thread::sleep(FRAME.saturating_sub(started.elapsed()));
        }
    }
}
