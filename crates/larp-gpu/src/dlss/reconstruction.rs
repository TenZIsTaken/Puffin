//! Admission model for the private two-evaluation reconstruction fixture.
//! No hooks, device calls or file I/O. For the compact profile and evidence
//! boundaries see docs/windows-reconstruction-reference.md.
#![cfg_attr(not(test), allow(dead_code))] // No capture hooks at this stage.

mod images;
pub(super) mod parameters;
use images::{Image, Links};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    History,
    Profile,
    Parameters,
    Binding,
    Version,
    Texture,
    Footprint,
    Budget,
    Recording,
    QueueOrder,
    Completion,
    Readback,
    Abandoned,
    Closed,
}

type Check<T = ()> = Result<T, Refusal>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Prior {
    SuccessfulSr,
    SuccessfulRr,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Feature {
    // Fresh IDs for lifetimes, never pointers or reusable NGX handles.
    context: u64,
    instance: u64,
    // Identity includes device/driver, NGX core, actually loaded model,
    // program and PSO hashes, feature creation arguments and guide kinds.
    identity: [u8; 32],
    creation: parameters::Creation,
}

#[derive(Clone, Debug)]
pub(super) struct Evaluation {
    feature: Feature,
    // Context dispatch count and a separate serial advanced under the NGX
    // lock for every attempted evaluation, including failed and SR calls.
    dispatch: u64,
    attempt: u64,
    prior: Prior,
    // Successful, converted RR only. None includes an unsuccessful RR
    // followed by a successful SR. Use the reset *inside* evaluate_with_history.
    rr_reset: Option<bool>,
    created_feature: bool,
    list: u64,
    // queue::presented() + 1 as used by rr::gather, never the input meter.
    present: u64,
    gbuffer_frame: u64,
    no_intervening_work_or_queries: bool,
    original_hdr_rcas: bool,
    guide_words: [u32; 16],
    sharpen_words: [u32; 4],
    links: Links,
    images: Vec<Image>,
}

impl Evaluation {
    fn check(&self, previous: Option<&Self>) -> Check {
        let f = self.feature;
        f.creation.check()?;
        if f.context == 0
            || f.instance == 0
            || f.identity == [0; 32]
            || self.created_feature
            || !self.no_intervening_work_or_queries
            || !self.original_hdr_rcas
            || self.sharpen_words != [2560, 1440, 0.2f32.to_bits(), 0]
        {
            return Err(Refusal::Profile);
        }
        if self.list == 0
            || self.dispatch < 2
            || self.attempt < 2
            || self.gbuffer_frame == 0
            || !matches!(self.present.checked_sub(self.gbuffer_frame), Some(0..=4))
        {
            return Err(Refusal::Recording);
        }
        if let Some(first) = previous {
            if self.prior != Prior::SuccessfulRr
                || self.rr_reset != Some(false)
                || f != first.feature
                || first.dispatch.checked_add(1) != Some(self.dispatch)
                || first.attempt.checked_add(1) != Some(self.attempt)
                || self.list == first.list
                || self.present < first.present
            {
                return Err(Refusal::History);
            }
        } else if self.prior != Prior::SuccessfulSr || self.rr_reset != Some(true) {
            return Err(Refusal::History);
        }
        self.links
            .ngx
            .matches_call(self.rr_reset, &self.guide_words)?;
        images::check(self, previous)
    }
}

/// From the actual signalled submission and position in execution order.
/// A deferred host callback alone has neither a queue nor a fence proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Submission {
    queue: usize,
    serial: u64,
    position: usize,
    fence: u64,
}

impl Submission {
    fn follows(self, earlier: Self) -> bool {
        self.queue == earlier.queue
            && if self.serial == earlier.serial {
                self.fence == earlier.fence && self.position > earlier.position
            } else {
                self.serial > earlier.serial && self.fence > earlier.fence
            }
    }
}

#[derive(Debug)]
pub(super) struct Captured<C> {
    pub evaluation: Evaluation,
    pub submission: Submission,
    pub cpu: C,
}

struct Slot<R, C> {
    evaluation: Evaluation,
    submission: Option<Submission>,
    awaiting: [u64; 2],
    reader: Option<R>,
    cpu: Option<C>,
    retired: bool,
}

/// R is the capture reader's private reference to a bundle of readbacks.
/// C is a CPU-only copy or checked digest. Independently call HostList::keep
/// on the native resources *before* issuing copy commands. A closed list
/// may execute again after landing. Only its clear/reset proves retirement.
///
/// Serialize events for the two claimed recording IDs. Discarding this state
/// must never be responsible for keeping a GPU command's resources alive.
pub(super) struct Pair<R, C> {
    slots: [Option<Slot<R, C>>; 2],
    error: Option<Refusal>,
    published: bool,
}

impl<R, C> Pair<R, C> {
    pub(super) fn new() -> Self {
        Self {
            slots: [None, None],
            error: None,
            published: false,
        }
    }

    // Failure is terminal for admission. Keep pending readers until landing
    // or explicit retirement of an unsubmitted recording.
    fn fail<T>(&mut self, reason: Refusal) -> Check<T> {
        for slot in self.slots.iter_mut().flatten() {
            slot.cpu = None;
        }
        Err(*self.error.get_or_insert(reason))
    }

    pub(super) fn admit(&mut self, evaluation: Evaluation, reader: R) -> Check {
        if let Some(reason) = self.error {
            return Err(reason);
        }
        if self.published || self.slots[1].is_some() {
            return self.fail(Refusal::Closed);
        }
        let first = self.slots[0].as_ref().map(|s| &s.evaluation);
        if let Err(reason) = evaluation.check(first) {
            return self.fail(reason);
        }
        let index = usize::from(first.is_some());
        self.slots[index] = Some(Slot {
            evaluation,
            reader: Some(reader),
            submission: None,
            awaiting: [0; 2],
            cpu: None,
            retired: false,
        });
        Ok(())
    }

    fn index(&mut self, list: u64) -> Check<usize> {
        if self.published {
            return Err(Refusal::Closed);
        }
        match self
            .slots
            .iter()
            .position(|s| s.as_ref().is_some_and(|s| s.evaluation.list == list))
        {
            Some(i) if self.slots[i].as_ref().is_some_and(|s| !s.retired) => Ok(i),
            _ => self.fail(Refusal::Recording),
        }
    }

    /// Call for every occurrence, including duplicate indices in Flight::order.
    pub(super) fn submitted(&mut self, list: u64, mark: Submission) -> Check {
        let i = self.index(list)?;
        if mark.queue >= 2 || mark.fence == 0 || mark.fence == u64::MAX {
            return self.fail(Refusal::QueueOrder);
        }
        let follows = i == 0
            || self.slots[0].as_ref().is_some_and(|s| {
                s.submission.is_some_and(|first| {
                    // A completed batch cannot acquire another list.
                    mark.follows(first) && (first.serial != mark.serial || s.reader.is_some())
                })
            });
        let slot = self.slots[i].as_mut().unwrap();
        // Even an invalid repeat can have GPU work outstanding.
        slot.awaiting[mark.queue] = slot.awaiting[mark.queue].max(mark.fence);
        let repeated = slot.submission.is_some();
        slot.submission.get_or_insert(mark);
        if mark.queue != crate::queues::GRAPHICS || mark.serial == 0 || repeated || !follows {
            return self.fail(Refusal::QueueOrder);
        }
        self.error.map_or(Ok(()), Err)
    }

    /// Called from a fence observer on either the waited or late path.
    /// Ok(false) is an early observation. No CPU copy before the GPU fence.
    pub(super) fn landed(
        &mut self,
        list: u64,
        queue: usize,
        completed: u64,
        copy: impl FnOnce(&Evaluation, &R) -> Option<C>,
    ) -> Check<bool> {
        let i = self.index(list)?;
        let slot = self.slots[i].as_mut().unwrap();
        if queue >= 2 || slot.awaiting[queue] == 0 || completed == u64::MAX {
            return self.fail(Refusal::Completion);
        }
        if completed < slot.awaiting[queue] {
            return self.error.map_or(Ok(false), Err);
        }
        slot.awaiting[queue] = 0;
        if slot.awaiting != [0; 2] {
            return self.error.map_or(Ok(false), Err);
        }
        let reader = slot.reader.take();
        if let Some(reason) = self.error {
            return Err(reason);
        }
        let Some(reader) = reader else {
            return self.fail(Refusal::Completion);
        };
        let Some(cpu) = copy(&slot.evaluation, &reader) else {
            return self.fail(Refusal::Readback);
        };
        slot.cpu = Some(cpu);
        Ok(true)
    }

    /// HostList::clear relinquishes the *old* recording ID. An unsubmitted
    /// reset abandons the pair. Both retirements are required to exclude
    /// another execution of either recording after an apparently valid read.
    pub(super) fn retired(&mut self, list: u64) -> Check<Option<[Captured<C>; 2]>> {
        let i = self.index(list)?;
        let slot = self.slots[i].as_mut().unwrap();
        if slot.submission.is_none() {
            slot.reader = None;
            slot.retired = true;
            return self.fail(Refusal::Abandoned);
        }
        if slot.awaiting != [0; 2] || slot.reader.is_some() {
            return self.fail(Refusal::Completion);
        }
        slot.retired = true;
        if let Some(reason) = self.error {
            return Err(reason);
        }
        if !self
            .slots
            .iter()
            .all(|s| s.as_ref().is_some_and(|s| s.retired && s.cpu.is_some()))
        {
            return Ok(None);
        }
        self.published = true;
        Ok(Some(std::mem::take(&mut self.slots).map(|slot| {
            let slot = slot.unwrap();
            Captured {
                evaluation: slot.evaluation,
                submission: slot.submission.unwrap(),
                cpu: slot.cpu.unwrap(),
            }
        })))
    }
}

#[cfg(test)]
mod tests;
