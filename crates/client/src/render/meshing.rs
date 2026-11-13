//! Background mesh building.

use super::mesh::{self, SectionMesh};
use super::models::BlockModels;
use super::padded::PaddedSection;
use crossbeam_channel::{Receiver, Sender, unbounded};
use lambda_world::SectionPos;
use std::sync::Arc;

pub struct MeshDone {
    pub pos: SectionPos,
    pub version: u64,
    pub mesh: SectionMesh,
}

/// A pool of threads building section meshes.
pub struct MeshWorkers {
    jobs: Option<Sender<(PaddedSection, u64)>>,
    done: Receiver<MeshDone>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl MeshWorkers {
    pub fn new(models: Arc<BlockModels>) -> Self {
        let (jobs, job_rx) = unbounded::<(PaddedSection, u64)>();
        let (done_tx, done) = unbounded();
        let count = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).max(1);
        let threads = (0..count)
            .map(|i| {
                let (rx, tx, models) = (job_rx.clone(), done_tx.clone(), models.clone());
                std::thread::Builder::new()
                    .name(format!("mesher-{i}"))
                    .spawn(move || {
                        for (section, version) in rx {
                            let mesh = mesh::build(&section, &models);
                            if tx.send(MeshDone { pos: section.pos, version, mesh }).is_err() {
                                break;
                            }
                        }
                    })
                    .expect("spawn mesher")
            })
            .collect();
        Self { jobs: Some(jobs), done, threads }
    }

    pub fn submit(&self, section: PaddedSection, version: u64) {
        self.jobs.as_ref().expect("running").send((section, version)).expect("meshers alive");
    }

    pub fn poll(&self) -> impl Iterator<Item = MeshDone> + '_ {
        self.done.try_iter()
    }
}

impl Drop for MeshWorkers {
    fn drop(&mut self) {
        self.jobs = None;
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}
