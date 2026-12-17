use std::fmt::{Debug, Formatter};
use std::io;
use std::ops::{Index, IndexMut};
use std::sync::{Arc, RwLock};
use std::thread::panicking;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

use crate::draw_target::{
    visual_line_count, DrawState, DrawStateWrapper, LineAdjust, LineType, ProgressDrawTarget,
    VisualLines,
};
use crate::progress_bar::ProgressBar;
use crate::state::DEFAULT_TAB_WIDTH;
#[cfg(all(target_arch = "wasm32", feature = "wasmbind"))]
use web_time::Instant;

/// Manages multiple progress bars, potentially from different threads.
///
/// # `ProgressBar` lifecycle in a `MultiProgress`
/// This section was written to help you avoid unexpected behavior when using `MultiProgress`. The two most common
/// issues that users face are:
///
/// 1. Inadvertent draws prior to adding to the `MultiProgress`
/// 2. `ProgressBar`s getting dropped too soon
///
/// ## Inadvertent draws
/// `MultiProgress` can only coordinate drawing progress bars on the screen if it is aware of them. A common bug is to
/// create a `ProgressBar`, accidentally cause it to draw (or tick), and then later add it to the `MultiProgress`. This
/// can lead to screen corruption since `MultiProgress` has no way to "undo" whatever the `ProgressBar` did before
/// the bar came under its purview.
///
/// Here's an example of potentially problematic code. The bar is created at (1) but added to the `MultiProgress` at
/// (2).
///
/// ```rust,ignore
/// // Bad code, do not use!
/// let m = MultiProgress::new();
/// let pb = ProgressBar::new(100);      // (1)
/// // It's awfully tempting to touch
/// // `pb`, before it's added to `m`...
/// m.add(pb);                           // (2)
/// ```
///
/// Instead, create the `ProgressBar` and add it to the `MultiProgress` as a single call:
///
/// ```rust,ignore
/// // Better code
/// let m = MultiProgress::new();
/// let pb = m.add(ProgressBar::new(100));
/// // Then style/exercise it as you please:
/// // e.g. pb.set_style()
/// ```
///
/// Future work may deprecate the "bad" API and steer users toward the "good" model. See <https://github.com/console-rs/indicatif/issues/677> for example.
///
/// ## Premature drops
/// Consider this code, with an overall "total" `ProgressBar` and an individual `ProgressBar` for each of 5 jobs. The
/// intention is that when each job bar finishes, it stays on the screen with the "DONE!" message. Also, during job
/// processing, we call [`MultiProgress::suspend`] to temporarily clear the terminal and manually print some extra
/// messages.
///
/// ```rust
/// use indicatif::{MultiProgress, ProgressBar, ProgressFinish, ProgressStyle};
/// use std::borrow::Cow;
///
/// fn main() {
///     let m = MultiProgress::new();
///     let sty = ProgressStyle::with_template(
///         "{prefix:<10} [{elapsed}] {bar:20.red/blue} {pos:>7}/{len:7} {msg}",
///     )
///     .unwrap()
///     .progress_chars("##-");
///
///     let total = m.add(ProgressBar::new(10));
///     total.set_style(sty.clone());
///     total.set_prefix("total");
///     for i in 0..5 {
///         let name = format!("Job #{i}");
///         let pb = m.insert_before(
///             &total,
///             ProgressBar::new(3).with_finish(ProgressFinish::WithMessage(Cow::Borrowed("DONE!"))),
///         );
///
///         pb.set_style(sty.clone());
///         pb.set_prefix(name);
///         for _ in 0..3 {
///             // Temporarily clear the screen so we can print a message to the terminal
///             m.suspend(|| {
///                 eprintln!("from job #{i}...");
///             });
///
///             pb.inc(1);
///         }
///         pb.finish_using_style();
///         total.inc(1);
///     }
///
///     total.finish();
/// }
/// ```
///
///
/// The issue is that at the end of each loop iteration, `pb` is dropped. Conceptually `MultiProgress` only maintains
/// weak references to `ProgressBar`s. At the next loop iteration, `suspend` causes `MultiProgress` to clear the screen.
/// `MultiProgress`' "zombie" algorithm ensures the dropped (zombie) bar is not left behind on the screen. But
/// `MultiProgress` can't reconstitute the 'finish' state (i.e. "DONE!" text), since the bar no longer exists.
///
/// The solution is to ensure each `ProgressBar` lives long enough:
/// ```rust,ignore
/// // Vec to hold handles
/// let mut pbs = vec![];
/// for i in 0..5 {
///     let name = format!("Job #{i}");
///     let pb = m.insert_before(
///         &total,
///         ProgressBar::new(3).with_finish(ProgressFinish::WithMessage(Cow::Borrowed("DONE!"))),
///     );
///     // Stash a handle to the pb to keep it alive till end of loop
///     pbs.push(pb.clone());
///
///     pb.set_style(sty.clone());
///     pb.set_prefix(name);
///     // ... snipped ...
/// }
/// ```
///
/// ## The "zombie" algorithm
/// The "zombie" algorithm is a compromise. If the user lets a `ProgressBar` drop, then it is taken as a strong hint that
/// we can forget about it. But, the [`MultiProgress::println`] method advertises the ability to print a message above
/// **all** progress bars.
///
/// As a compromise, `MultiProgress` will keep track of how many lines of text were last printed to the screen, even for
/// `ProgressBar`s that have dropped. But the next time `MultiProgress` clears the screen, e.g. for a
/// [`MultiProgress::suspend`] or [`MultiProgress::println`], any so-called "zombie lines" at the head of the list are wiped
/// but then not re-drawn. If you really want those lines to be persisted on screen, then keep the `ProgressBar`s around
/// longer, as described in the previous section.
///
#[derive(Debug, Clone)]
pub struct MultiProgress {
    pub state: Arc<RwLock<MultiState>>,
}

impl Default for MultiProgress {
    fn default() -> Self {
        Self::with_draw_target(ProgressDrawTarget::stderr())
    }
}

impl MultiProgress {
    /// Creates a new multi progress object.
    ///
    /// Progress bars added to this object by default draw directly to stderr, and refresh
    /// a maximum of 15 times a second. To change the refresh rate [set] the [draw target] to
    /// one with a different refresh rate.
    ///
    /// [set]: MultiProgress::set_draw_target
    /// [draw target]: ProgressDrawTarget
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a new multi progress object with the given draw target.
    pub fn with_draw_target(draw_target: ProgressDrawTarget) -> Self {
        Self {
            state: Arc::new(RwLock::new(MultiState::new(draw_target))),
        }
    }

    /// Sets a different draw target for the multiprogress bar.
    ///
    /// Use [`MultiProgress::with_draw_target`] to set the draw target during creation.
    pub fn set_draw_target(&self, target: ProgressDrawTarget) {
        let mut state = self.state.write().unwrap();
        state.draw_target.disconnect(Instant::now());
        state.draw_target = target;
    }

    /// Set whether we should try to move the cursor when possible instead of clearing lines.
    ///
    /// This can reduce flickering, but do not enable it if you intend to change the number of
    /// progress bars.
    pub fn set_move_cursor(&self, move_cursor: bool) {
        self.state
            .write()
            .unwrap()
            .draw_target
            .set_move_cursor(move_cursor);
    }

    /// Set alignment flag
    pub fn set_alignment(&self, alignment: MultiProgressAlignment) {
        self.state.write().unwrap().alignment = alignment;
    }

    /// Adds a progress bar.
    ///
    /// The progress bar added will have the draw target changed to a
    /// remote draw target that is intercepted by the multi progress
    /// object overriding custom [`ProgressDrawTarget`] settings.
    ///
    /// The progress bar will be positioned below all other bars currently
    /// in the [`MultiProgress`].
    ///
    /// Adding a progress bar that is already a member of the [`MultiProgress`]
    /// will have no effect.
    pub fn add(&self, pb: ProgressBar) -> ProgressBar {
        self.internalize(InsertLocation::End, pb)
    }

    /// Inserts a progress bar.
    ///
    /// The progress bar inserted at position `index` will have the draw
    /// target changed to a remote draw target that is intercepted by the
    /// multi progress object overriding custom [`ProgressDrawTarget`] settings.
    ///
    /// If `index >= MultiProgressState::objects.len()`, the progress bar
    /// is added to the end of the list.
    ///
    /// Inserting a progress bar that is already a member of the [`MultiProgress`]
    /// will have no effect.
    pub fn insert(&self, index: usize, pb: ProgressBar) -> ProgressBar {
        self.internalize(InsertLocation::Index(index), pb)
    }

    /// Inserts a progress bar from the back.
    ///
    /// The progress bar inserted at position `MultiProgressState::objects.len() - index`
    /// will have the draw target changed to a remote draw target that is
    /// intercepted by the multi progress object overriding custom
    /// [`ProgressDrawTarget`] settings.
    ///
    /// If `index >= MultiProgressState::objects.len()`, the progress bar
    /// is added to the start of the list.
    ///
    /// Inserting a progress bar that is already a member of the [`MultiProgress`]
    /// will have no effect.
    pub fn insert_from_back(&self, index: usize, pb: ProgressBar) -> ProgressBar {
        self.internalize(InsertLocation::IndexFromBack(index), pb)
    }

    /// Inserts a progress bar before an existing one.
    ///
    /// The progress bar added will have the draw target changed to a
    /// remote draw target that is intercepted by the multi progress
    /// object overriding custom [`ProgressDrawTarget`] settings.
    ///
    /// Inserting a progress bar that is already a member of the [`MultiProgress`]
    /// will have no effect.
    ///
    /// If `before` is not a member of this [`MultiProgress`] (for example because it was
    /// removed), the progress bar is added to the start of the list.
    pub fn insert_before(&self, before: &ProgressBar, pb: ProgressBar) -> ProgressBar {
        let location = match self.member_index(before) {
            Some(idx) => InsertLocation::Before(idx),
            None => InsertLocation::Start,
        };
        self.internalize(location, pb)
    }

    /// Inserts a progress bar after an existing one.
    ///
    /// The progress bar added will have the draw target changed to a
    /// remote draw target that is intercepted by the multi progress
    /// object overriding custom [`ProgressDrawTarget`] settings.
    ///
    /// Inserting a progress bar that is already a member of the [`MultiProgress`]
    /// will have no effect.
    ///
    /// If `after` is not a member of this [`MultiProgress`] (for example because it was
    /// removed), the progress bar is added to the end of the list, like [`MultiProgress::add`].
    pub fn insert_after(&self, after: &ProgressBar, pb: ProgressBar) -> ProgressBar {
        let location = match self.member_index(after) {
            Some(idx) => InsertLocation::After(idx),
            None => InsertLocation::End,
        };
        self.internalize(location, pb)
    }

    /// Returns the opaque index of `pb` if it is a member of this [`MultiProgress`].
    fn member_index(&self, pb: &ProgressBar) -> Option<MultiStateIndex> {
        let idx = pb.index()?;
        pb.state()
            .draw_target
            .remote()
            .is_some_and(|(owner, _)| Arc::ptr_eq(&self.state, owner))
            .then_some(idx)
    }

    /// Removes a progress bar.
    ///
    /// The progress bar is removed only if it was previously inserted or added
    /// by the methods [`MultiProgress::insert`] or [`MultiProgress::add`].
    /// If the passed progress bar does not satisfy the condition above,
    /// the `remove` method does nothing.
    pub fn remove(&self, pb: &ProgressBar) {
        let mut state = pb.state();
        let idx = match &state.draw_target.remote() {
            Some((owner, idx)) if Arc::ptr_eq(&self.state, owner) => *idx,
            _ => return,
        };

        state.draw_target = ProgressDrawTarget::hidden();
        self.state.write().unwrap().remove_idx(idx);
    }

    fn internalize(&self, location: InsertLocation, pb: ProgressBar) -> ProgressBar {
        // Adding a progress bar that is already a member of this `MultiProgress` is a no-op.
        if pb
            .state()
            .draw_target
            .remote()
            .is_some_and(|(state, _)| Arc::ptr_eq(state, &self.state))
        {
            return pb;
        }

        let mut state = self.state.write().unwrap();
        let idx = state.insert(location);
        drop(state);

        pb.set_draw_target(ProgressDrawTarget::new_remote(self.state.clone(), idx));
        pb
    }

    /// Print a log line above all progress bars in the [`MultiProgress`]
    ///
    /// If the draw target is hidden (e.g. when standard output is not a terminal), `println()`
    /// will not do anything.
    pub fn println<I: AsRef<str>>(&self, msg: I) -> io::Result<()> {
        let mut state = self.state.write().unwrap();
        state.println(msg, Instant::now())
    }

    /// Hide all progress bars temporarily, execute `f`, then redraw the [`MultiProgress`]
    ///
    /// Executes 'f' even if the draw target is hidden.
    ///
    /// Useful for external code that writes to the standard output.
    ///
    /// **Note:** The internal lock is held while `f` is executed. Other threads trying to print
    /// anything on the progress bar will be blocked until `f` finishes.
    /// Therefore, it is recommended to avoid long-running operations in `f`.
    pub fn suspend<F: FnOnce() -> R, R>(&self, f: F) -> R {
        let mut state = self.state.write().unwrap();
        state.suspend(f, Instant::now())
    }

    pub fn clear(&self) -> io::Result<()> {
        self.state.write().unwrap().clear(Instant::now())
    }

    pub fn is_hidden(&self) -> bool {
        self.state.read().unwrap().draw_target.is_hidden()
    }
}

#[derive(Debug)]
pub struct MultiState {
    /// The collection of states corresponding to progress bars
    members: MultiStateMembers,
    /// Set of removed bars, should have corresponding members in the `members` vector with a
    /// `draw_state` of `None`.
    free_set: Vec<MultiStateIndex>,
    /// Indices to the `members` to maintain correct visual order
    ordering: Vec<MultiStateIndex>,
    /// Target for draw operation for MultiProgress
    pub(crate) draw_target: ProgressDrawTarget,
    /// Controls how the multi progress is aligned if some of its progress bars get removed, default is `Top`
    alignment: MultiProgressAlignment,
    /// Lines to be drawn above everything else in the MultiProgress. These specifically come from
    /// calling `ProgressBar::println` on a pb that is connected to a `MultiProgress`.
    orphan_lines: Vec<LineType>,
    /// The count of currently visible zombie lines.
    zombie_lines_count: VisualLines,
}

impl MultiState {
    fn new(draw_target: ProgressDrawTarget) -> Self {
        Self {
            members: MultiStateMembers::default(),
            free_set: vec![],
            ordering: vec![],
            draw_target,
            alignment: MultiProgressAlignment::default(),
            orphan_lines: Vec::new(),
            zombie_lines_count: VisualLines::default(),
        }
    }

    pub(crate) fn mark_zombie(&mut self, index: MultiStateIndex) {
        self.members[index].is_zombie = true;

        // If the zombie is not the first visual bar then we must wait until the bars above it
        // finish before reaping it.
        if index != self.ordering.first().copied().unwrap() {
            return;
        }

        let width = self.draw_target.width().map(usize::from);
        let mut needs_draw = false;
        let mut reap_indices = Vec::new();
        let mut line_count = VisualLines::default();

        for &idx in &self.ordering {
            let member = &self.members[idx];
            if !member.is_zombie {
                break;
            }
            if member.is_clipped {
                needs_draw = true;
            }
            if let Some((draw_state, width)) = member.draw_state.as_ref().zip(width) {
                line_count += draw_state.visual_line_count(.., width);
            }
            reap_indices.push(idx);
        }

        if needs_draw && width.is_some() {
            // At least one leading zombie was clipped by the terminal height and never drawn.
            // Redraw so all leading zombies are flushed as static lines and reaped.
            let _ = self.draw(true, None, Instant::now());
            return;
        }

        // Track the total number of zombie lines on the screen
        self.zombie_lines_count = self.zombie_lines_count.saturating_add(line_count);

        // Make `DrawTarget` forget about the zombie lines so that they aren't cleared on next draw.
        self.draw_target
            .adjust_last_line_count(LineAdjust::Keep(line_count));

        for idx in reap_indices {
            self.remove_idx(idx);
        }
    }

    pub(crate) fn draw(
        &mut self,
        mut force_draw: bool,
        extra_lines: Option<Vec<LineType>>,
        now: Instant,
    ) -> io::Result<()> {
        if panicking() {
            return Ok(());
        }

        let width = match self.draw_target.width() {
            Some(width) => width as usize,
            None => return Ok(()),
        };
        let height = self.draw_target.height().map(VisualLines::from);

        // Assumption: if extra_lines is not None, then it has at least one line
        debug_assert_eq!(
            extra_lines.is_some(),
            extra_lines.as_ref().map(Vec::len).unwrap_or_default() > 0
        );

        let mut reap_indices = vec![];

        // Reap all consecutive 'zombie' progress bars from head of the list.
        let mut adjust = VisualLines::default();
        for &index in &self.ordering {
            let member = &self.members[index];
            if !member.is_zombie {
                break;
            }

            let line_count = member
                .draw_state
                .as_ref()
                .map(|d| d.visual_line_count(.., width))
                .unwrap_or_default();

            // Track the number of zombie lines that will be drawn by this call to draw.
            adjust += line_count;

            reap_indices.push(index);
        }

        // If this draw is due to a `println`, then we need to erase all the zombie lines.
        // This is because `println` is supposed to appear above all other elements in the
        // `MultiProgress`.
        if extra_lines.is_some() {
            self.draw_target
                .adjust_last_line_count(LineAdjust::Clear(self.zombie_lines_count));
            self.zombie_lines_count = VisualLines::default();
        }

        let orphan_visual_line_count = visual_line_count(&self.orphan_lines, width);
        force_draw |= orphan_visual_line_count > VisualLines::default();
        let mut drawable = match self.draw_target.drawable(force_draw, now) {
            Some(drawable) => drawable,
            None => return Ok(()),
        };

        let mut draw_state = drawable.state();
        draw_state.alignment = self.alignment;

        if let Some(extra_lines) = &extra_lines {
            draw_state.lines.extend_from_slice(extra_lines.as_slice());
        }

        // Add lines from `ProgressBar::println` call.
        draw_state.lines.append(&mut self.orphan_lines);

        let reap_count = reap_indices.len();
        let mut real_height = VisualLines::default();
        let mut clipped = false;

        if extra_lines.is_none() {
            // Reaped zombies are written one final time as static lines above active bars so they
            // are not truncated by the terminal height and do not take space from active bars.
            for &index in &self.ordering[..reap_count] {
                let member = &self.members[index];
                if let Some(state) = &member.draw_state {
                    draw_state
                        .lines
                        .extend(state.lines.iter().map(|line| match line {
                            LineType::Bar(s) => LineType::Text(s.clone()),
                            other => other.clone(),
                        }));
                }
            }
        } else {
            for &index in &self.ordering[..reap_count] {
                let member = &self.members[index];
                if let Some(state) = &member.draw_state {
                    for line in &state.lines {
                        draw_state.lines.push(line.clone());
                        if matches!(line, LineType::Bar(_)) {
                            if let Some(term_height) = height {
                                let line_height = line.wrapped_height(width);
                                if clipped || real_height + line_height > term_height {
                                    clipped = true;
                                } else {
                                    real_height += line_height;
                                }
                            }
                        }
                    }
                }
            }
        }

        for &index in &self.ordering[reap_count..] {
            let member = &mut self.members[index];
            let mut member_clipped = false;
            if let Some(state) = &member.draw_state {
                for line in &state.lines {
                    draw_state.lines.push(line.clone());
                    if matches!(line, LineType::Bar(_)) {
                        if let Some(term_height) = height {
                            let line_height = line.wrapped_height(width);
                            if clipped || real_height + line_height > term_height {
                                clipped = true;
                                member_clipped = true;
                            } else {
                                real_height += line_height;
                            }
                        }
                    }
                }
            }
            member.is_clipped = member_clipped;
        }

        drop(draw_state);
        let drawable = drawable.draw();

        for index in reap_indices {
            self.remove_idx(index);
        }

        // Track the total number of zombie lines kept on the screen.
        if extra_lines.is_none() {
            self.zombie_lines_count = self.zombie_lines_count.saturating_add(adjust);
        }

        drawable
    }

    pub(crate) fn println<I: AsRef<str>>(&mut self, msg: I, now: Instant) -> io::Result<()> {
        let msg = msg.as_ref();

        // If msg is "", make sure a line is still printed
        let lines: Vec<LineType> = match msg.is_empty() {
            false => msg
                .lines()
                .map(|l| LineType::Text(l.replace('\t', &" ".repeat(DEFAULT_TAB_WIDTH))))
                .collect(),
            true => vec![LineType::Empty],
        };

        self.draw(true, Some(lines), now)
    }

    pub(crate) fn draw_state(&mut self, idx: MultiStateIndex) -> DrawStateWrapper<'_> {
        let member = self.members.get_mut(idx).unwrap();
        // alignment is handled by the `MultiProgress`'s underlying draw target, so there is no
        // point in propagating it here.
        let state = member.draw_state.get_or_insert(DrawState::default());

        DrawStateWrapper::for_multi(state, &mut self.orphan_lines)
    }

    pub(crate) fn suspend<F: FnOnce() -> R, R>(&mut self, f: F, now: Instant) -> R {
        self.clear(now).unwrap();
        let ret = f();
        self.draw(true, None, Instant::now()).unwrap();
        ret
    }

    fn insert(&mut self, location: InsertLocation) -> MultiStateIndex {
        let idx = if let Some(idx) = self.free_set.pop() {
            self.members[idx] = MultiStateMember::default();
            idx
        } else {
            self.members.push(MultiStateMember::default());
            MultiStateIndex(self.members.len() - 1)
        };

        match location {
            InsertLocation::Start => self.ordering.insert(0, idx),
            InsertLocation::End => self.ordering.push(idx),
            InsertLocation::Index(pos) => {
                let pos = Ord::min(pos, self.ordering.len());
                self.ordering.insert(pos, idx);
            }
            InsertLocation::IndexFromBack(pos) => {
                let pos = self.ordering.len().saturating_sub(pos);
                self.ordering.insert(pos, idx);
            }
            InsertLocation::After(after_idx) => {
                self.ordering.insert(self.visual_index(after_idx) + 1, idx);
            }
            InsertLocation::Before(before_idx) => {
                self.ordering.insert(self.visual_index(before_idx), idx);
            }
        }

        assert_eq!(
            self.len(),
            self.ordering.len(),
            "Draw state is inconsistent"
        );

        idx
    }

    fn clear(&mut self, now: Instant) -> io::Result<()> {
        for &index in &self.ordering {
            self.members[index].is_clipped = false;
        }
        match self.draw_target.drawable(true, now) {
            Some(mut drawable) => {
                // Make the clear operation also wipe out zombie lines
                drawable.adjust_last_line_count(LineAdjust::Clear(self.zombie_lines_count));
                self.zombie_lines_count = VisualLines::default();
                drawable.clear()
            }
            None => Ok(()),
        }
    }

    fn remove_idx(&mut self, idx: MultiStateIndex) {
        if self.free_set.contains(&idx) {
            return;
        }

        self.members[idx] = MultiStateMember::default();
        self.free_set.push(idx);
        self.ordering.retain(|&x| x != idx);

        assert_eq!(
            self.len(),
            self.ordering.len(),
            "Draw state is inconsistent"
        );
    }

    fn len(&self) -> usize {
        self.members.len() - self.free_set.len()
    }

    /// Map from opaque index to position on screen.
    pub(crate) fn visual_index(&self, opaque_index: MultiStateIndex) -> usize {
        self.ordering
            .iter()
            .position(|v| *v == opaque_index)
            .expect("no such member")
    }
}

/// Newtype around `Vec<MultiStateMember>` using `MultiStateIndex` as index type.
#[derive(Debug, Default)]
struct MultiStateMembers(Vec<MultiStateMember>);

impl MultiStateMembers {
    fn get_mut(&mut self, index: MultiStateIndex) -> Option<&mut MultiStateMember> {
        self.0.get_mut(index.0)
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn push(&mut self, value: MultiStateMember) {
        self.0.push(value);
    }
}

impl Index<MultiStateIndex> for MultiStateMembers {
    type Output = MultiStateMember;
    fn index(&self, index: MultiStateIndex) -> &Self::Output {
        &self.0[index.0]
    }
}

impl IndexMut<MultiStateIndex> for MultiStateMembers {
    fn index_mut(&mut self, index: MultiStateIndex) -> &mut Self::Output {
        &mut self.0[index.0]
    }
}

/// Opaque index into `MultiStateMembers`
///
/// This value is an implementation detail and does not necessarily correspond to visual
/// position on the screen.
///
/// It is an index into `MultiState::members`, which is not in any particular order (due to
/// reclaiming of indices from the `MultiState::free_set`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(test, derive(Default))]
pub(crate) struct MultiStateIndex(usize);

#[derive(Default)]
struct MultiStateMember {
    /// Draw state will be `None` for members that haven't been drawn before, or for entries that
    /// correspond to something in the free set.
    draw_state: Option<DrawState>,
    /// Whether the corresponding progress bar (more precisely, `BarState`) has been dropped.
    is_zombie: bool,
    /// Whether any of this member's bar lines were clipped by the terminal height on the last draw.
    is_clipped: bool,
}

impl Debug for MultiStateMember {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MultiStateElement")
            .field("draw_state", &self.draw_state)
            .field("is_zombie", &self.is_zombie)
            .finish_non_exhaustive()
    }
}

/// Vertical alignment of a multi progress.
///
/// The alignment controls how the multi progress is aligned if some of its progress bars get removed.
/// E.g. [`Top`](MultiProgressAlignment::Top) alignment (default), when _progress bar 2_ is removed:
/// ```ignore
/// [0/100] progress bar 1        [0/100] progress bar 1
/// [0/100] progress bar 2   =>   [0/100] progress bar 3
/// [0/100] progress bar 3
/// ```
///
/// [`Bottom`](MultiProgressAlignment::Bottom) alignment
/// ```ignore
/// [0/100] progress bar 1
/// [0/100] progress bar 2   =>   [0/100] progress bar 1
/// [0/100] progress bar 3        [0/100] progress bar 3
/// ```
#[derive(Debug, Copy, Clone, Default)]
pub enum MultiProgressAlignment {
    #[default]
    Top,
    Bottom,
}

enum InsertLocation {
    Start,
    End,
    Index(usize),
    IndexFromBack(usize),
    After(MultiStateIndex),
    Before(MultiStateIndex),
}

#[cfg(test)]
mod tests {
    use crate::{MultiProgress, ProgressBar, ProgressDrawTarget};

    macro_rules! idx {
        ($x:expr) => {
            crate::multi::MultiStateIndex($x)
        };
    }

    macro_rules! idx_vec {
        ( $( $x:expr ),* ) => {
            vec![$(crate::multi::MultiStateIndex($x), )*]
        };
    }

    #[test]
    fn late_pb_drop() {
        let pb = ProgressBar::new(10);
        let mpb = MultiProgress::new();
        // This clone call is required to trigger a now fixed bug.
        // See <https://github.com/console-rs/indicatif/pull/141> for context
        #[allow(clippy::redundant_clone)]
        mpb.add(pb.clone());
    }

    #[test]
    fn progress_bar_sync_send() {
        let _: Box<dyn Sync> = Box::new(ProgressBar::new(1));
        let _: Box<dyn Send> = Box::new(ProgressBar::new(1));
        let _: Box<dyn Sync> = Box::new(MultiProgress::new());
        let _: Box<dyn Send> = Box::new(MultiProgress::new());
    }

    #[test]
    fn multi_progress_hidden() {
        let mpb = MultiProgress::with_draw_target(ProgressDrawTarget::hidden());
        let pb = mpb.add(ProgressBar::new(123));
        pb.finish();
    }

    #[test]
    fn multi_progress_modifications() {
        let mp = MultiProgress::new();
        let p0 = mp.add(ProgressBar::new(1));
        let p1 = mp.add(ProgressBar::new(1));
        let p2 = mp.add(ProgressBar::new(1));
        let p3 = mp.add(ProgressBar::new(1));

        // Check position of bars on screen
        assert_eq!(
            &[
                p0.visual_index().unwrap(),
                p1.visual_index().unwrap(),
                p2.visual_index().unwrap(),
                p3.visual_index().unwrap()
            ],
            &[0, 1, 2, 3]
        );

        mp.remove(&p2);
        mp.remove(&p1);

        assert_eq!(
            &[p0.visual_index().unwrap(), p3.visual_index().unwrap()],
            &[0, 1]
        );

        let p4 = mp.insert(1, ProgressBar::new(1));
        assert_eq!(p4.visual_index().unwrap(), 1);

        let state = mp.state.read().unwrap();
        // the removed place for p1 is reused
        assert_eq!(state.members.len(), 4);
        assert_eq!(state.len(), 3);

        // free_set may contain 1 or 2
        match state.free_set.last() {
            Some(idx!(1)) => {
                assert_eq!(state.ordering, idx_vec![0, 2, 3]);
                assert!(state.members[idx!(1)].draw_state.is_none());
                assert_eq!(p4.index().unwrap(), idx!(2));
            }
            Some(idx!(2)) => {
                assert_eq!(state.ordering, idx_vec![0, 1, 3]);
                assert!(state.members[idx!(2)].draw_state.is_none());
                assert_eq!(p4.index().unwrap(), idx!(1));
            }
            _ => unreachable!(),
        }

        assert_eq!(p0.index().unwrap(), idx!(0));
        assert_eq!(p1.index(), None);
        assert_eq!(p2.index(), None);
        assert_eq!(p3.index().unwrap(), idx!(3));

        // Check position of bars on screen
        assert_eq!(
            &[
                p0.visual_index(),
                p1.visual_index(),
                p2.visual_index(),
                p3.visual_index(),
                p4.visual_index()
            ],
            &[Some(0), None, None, Some(2), Some(1)]
        );
    }

    #[test]
    fn multi_progress_insert_from_back() {
        let mp = MultiProgress::new();
        let p0 = mp.add(ProgressBar::new(1));
        let p1 = mp.add(ProgressBar::new(1));
        let p2 = mp.add(ProgressBar::new(1));
        let p3 = mp.insert_from_back(1, ProgressBar::new(1));
        let p4 = mp.insert_from_back(10, ProgressBar::new(1));

        let state = mp.state.read().unwrap();
        assert_eq!(state.ordering, idx_vec![4, 0, 1, 3, 2]);
        assert_eq!(p0.index().unwrap(), idx!(0));
        assert_eq!(p1.index().unwrap(), idx!(1));
        assert_eq!(p2.index().unwrap(), idx!(2));
        assert_eq!(p3.index().unwrap(), idx!(3));
        assert_eq!(p4.index().unwrap(), idx!(4));

        // Check position of bars on screen
        assert_eq!(
            &[
                p0.visual_index().unwrap(),
                p1.visual_index().unwrap(),
                p2.visual_index().unwrap(),
                p3.visual_index().unwrap(),
                p4.visual_index().unwrap()
            ],
            &[1, 2, 4, 3, 0]
        );
    }

    #[test]
    fn multi_progress_insert_after() {
        let mp = MultiProgress::new();
        let p0 = mp.add(ProgressBar::new(1));
        let p1 = mp.add(ProgressBar::new(1));
        let p2 = mp.add(ProgressBar::new(1));
        let p3 = mp.insert_after(&p2, ProgressBar::new(1));
        let p4 = mp.insert_after(&p0, ProgressBar::new(1));

        let state = mp.state.read().unwrap();
        assert_eq!(state.ordering, idx_vec![0, 4, 1, 2, 3]);
        assert_eq!(p0.index().unwrap(), idx!(0));
        assert_eq!(p1.index().unwrap(), idx!(1));
        assert_eq!(p2.index().unwrap(), idx!(2));
        assert_eq!(p3.index().unwrap(), idx!(3));
        assert_eq!(p4.index().unwrap(), idx!(4));

        // Check position of bars on screen
        assert_eq!(
            &[
                p0.visual_index().unwrap(),
                p1.visual_index().unwrap(),
                p2.visual_index().unwrap(),
                p3.visual_index().unwrap(),
                p4.visual_index().unwrap()
            ],
            &[0, 2, 3, 4, 1]
        );
    }

    #[test]
    fn multi_progress_insert_before() {
        let mp = MultiProgress::new();
        let p0 = mp.add(ProgressBar::new(1));
        let p1 = mp.add(ProgressBar::new(1));
        let p2 = mp.add(ProgressBar::new(1));
        let p3 = mp.insert_before(&p0, ProgressBar::new(1));
        let p4 = mp.insert_before(&p2, ProgressBar::new(1));

        let state = mp.state.read().unwrap();
        assert_eq!(state.ordering, idx_vec![3, 0, 1, 4, 2]);
        assert_eq!(p0.index().unwrap(), idx!(0));
        assert_eq!(p1.index().unwrap(), idx!(1));
        assert_eq!(p2.index().unwrap(), idx!(2));
        assert_eq!(p3.index().unwrap(), idx!(3));
        assert_eq!(p4.index().unwrap(), idx!(4));

        // Check position of bars on screen
        assert_eq!(
            &[
                p0.visual_index().unwrap(),
                p1.visual_index().unwrap(),
                p2.visual_index().unwrap(),
                p3.visual_index().unwrap(),
                p4.visual_index().unwrap()
            ],
            &[1, 2, 4, 0, 3]
        );
    }

    #[test]
    fn multi_progress_insert_next_to_non_member() {
        let mp = MultiProgress::with_draw_target(ProgressDrawTarget::hidden());
        let p0 = mp.add(ProgressBar::new(1));
        let p1 = mp.add(ProgressBar::new(1));

        // A removed bar is no longer a member. `insert_before` falls back to the start and
        // `insert_after` to the end, instead of panicking.
        mp.remove(&p0);
        let p2 = mp.insert_before(&p0, ProgressBar::new(1));
        let p3 = mp.insert_after(&p0, ProgressBar::new(1));

        // The same goes for a bar that was never added, or that belongs to another `MultiProgress`.
        let other = MultiProgress::with_draw_target(ProgressDrawTarget::hidden());
        let o0 = other.add(ProgressBar::new(1));
        let p4 = mp.insert_before(&o0, ProgressBar::new(1));
        let p5 = mp.insert_after(&ProgressBar::new(1), ProgressBar::new(1));

        // p4 and p2 were inserted before a non-member, so they lead. p3 and p5 were inserted
        // after a non-member, so they trail. p1 is the bar that was already present.
        assert_eq!(p4.visual_index(), Some(0));
        assert_eq!(p2.visual_index(), Some(1));
        assert_eq!(p1.visual_index(), Some(2));
        assert_eq!(p3.visual_index(), Some(3));
        assert_eq!(p5.visual_index(), Some(4));
        assert_eq!(p0.visual_index(), None);
        assert_eq!(o0.visual_index(), Some(0));
        assert_eq!(other.state.read().unwrap().ordering.len(), 1);

        // The state is still consistent and can be used afterwards.
        mp.remove(&p1);
        assert_eq!(p4.visual_index(), Some(0));
        assert_eq!(p2.visual_index(), Some(1));
        assert_eq!(p3.visual_index(), Some(2));
        assert_eq!(p5.visual_index(), Some(3));
    }

    #[test]
    fn multi_progress_insert_before_and_after() {
        let mp = MultiProgress::new();
        let p0 = mp.add(ProgressBar::new(1));
        let p1 = mp.add(ProgressBar::new(1));
        let p2 = mp.add(ProgressBar::new(1));
        let p3 = mp.insert_before(&p0, ProgressBar::new(1));
        let p4 = mp.insert_after(&p3, ProgressBar::new(1));
        let p5 = mp.insert_after(&p3, ProgressBar::new(1));
        let p6 = mp.insert_before(&p1, ProgressBar::new(1));

        let state = mp.state.read().unwrap();
        assert_eq!(state.ordering, idx_vec![3, 5, 4, 0, 6, 1, 2]);
        assert_eq!(p0.index().unwrap(), idx!(0));
        assert_eq!(p1.index().unwrap(), idx!(1));
        assert_eq!(p2.index().unwrap(), idx!(2));
        assert_eq!(p3.index().unwrap(), idx!(3));
        assert_eq!(p4.index().unwrap(), idx!(4));
        assert_eq!(p5.index().unwrap(), idx!(5));
        assert_eq!(p6.index().unwrap(), idx!(6));

        // Check position of bars on screen
        assert_eq!(
            &[
                p0.visual_index().unwrap(),
                p1.visual_index().unwrap(),
                p2.visual_index().unwrap(),
                p3.visual_index().unwrap(),
                p4.visual_index().unwrap(),
                p5.visual_index().unwrap(),
                p6.visual_index().unwrap()
            ],
            &[3, 5, 6, 0, 2, 1, 4]
        );
    }

    #[test]
    fn removing_a_progress_bar_from_another_multi_progress_is_a_noop() {
        let first = MultiProgress::with_draw_target(ProgressDrawTarget::hidden());
        let second = MultiProgress::with_draw_target(ProgressDrawTarget::hidden());
        let bar = second.add(ProgressBar::hidden());

        first.remove(&bar);

        assert!(first.state.read().unwrap().ordering.is_empty());
        assert_eq!(second.state.read().unwrap().ordering, idx_vec![0]);

        second.remove(&bar);
        assert!(second.state.read().unwrap().ordering.is_empty());
    }

    #[test]
    fn multi_progress_multiple_remove() {
        let mp = MultiProgress::new();
        let p0 = mp.add(ProgressBar::new(1));
        let p1 = mp.add(ProgressBar::new(1));
        // double remove beyond the first one have no effect
        mp.remove(&p0);
        mp.remove(&p0);
        mp.remove(&p0);

        let state = mp.state.read().unwrap();
        // the removed place for p1 is reused
        assert_eq!(state.members.len(), 2);
        assert_eq!(state.free_set.len(), 1);
        assert_eq!(state.len(), 1);
        assert!(state.members[idx!(0)].draw_state.is_none());
        assert_eq!(state.free_set.last(), Some(&idx!(0)));

        assert_eq!(state.ordering, idx_vec![1]);
        assert_eq!(p0.index(), None);
        assert_eq!(p1.index().unwrap(), idx!(1));
    }

    #[test]
    fn mp_no_crash_double_add() {
        let mp = MultiProgress::new();
        let pb = mp.add(ProgressBar::new(10));
        mp.add(pb);
    }

    #[test]
    fn mp_double_add_is_noop() {
        let mp = MultiProgress::new();
        let p0 = mp.add(ProgressBar::new(10));
        let p1 = mp.add(ProgressBar::new(10));

        // Adding or inserting bars that are already members should have no effect
        let p0 = mp.add(p0);
        let p1 = mp.insert(0, p1);
        let p0 = mp.insert_after(&p1, p0);

        let state = mp.state.read().unwrap();
        assert_eq!(state.members.len(), 2);
        assert_eq!(state.ordering, idx_vec![0, 1]);
        drop(state);

        assert_eq!(p0.visual_index(), Some(0));
        assert_eq!(p1.visual_index(), Some(1));
    }
}
