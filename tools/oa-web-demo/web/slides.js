// The opening slides of the page: their words, and the small state machine that says which one shows.
// No DOM and no storage here; demo.js reads and writes the first-visit flag and draws the slides.

export const SLIDES = [
  {
    title: 'What this is',
    text: 'This is OpenATCA, an air traffic control system we are building in the open. You are looking at its radar display working one recorded hour of real airline traffic over Denver, from 17 November 2026. It all runs in your browser. It is a prototype, not an FAA system.',
  },
  {
    title: 'Why we are building it',
    text: 'The FAA\'s en route and terminal systems, ERAM and STARS, are decades old and closed. OpenATCA is meant to replace them with software anyone can read, test and check, held to the FAA\'s own safety standards.',
  },
  {
    title: 'What to try',
    text: 'You are working one sector. Click an aircraft, type an entry such as ASSIGNED 11000 and press Enter, and the simulated pilot reads it back. Conflict alerts are graded by how soon the loss of separation is: the tag on the data block reads CA, CA! or CA!!, and the list names the most urgent first. The three grades and the times that separate them are ours, because the NTSB recommends grading the alert (A-26-20) but no source gives the numbers. If you are a controller, tell us where this differs from your scope, what is missing, and what would get in your way on a real shift.',
  },
  {
    title: 'Tell us what you find',
    text: 'Email connor@avilalabs.org, or open an issue at github.com/AvilaLabs/OpenATCA. Press ? at any time to save a report file that replays exactly what you saw. Nothing is sent from this page.',
  },
];

export const FEEDBACK_SLIDE = 3;

// The slides' state. `onChange(open, index)` is called after each change, so the page draws it and
// pauses or resumes the demo. `seen` is whether the first-visit flag is set; `remember` sets it.
export class Intro {
  constructor({count = SLIDES.length, seen, remember, onChange}) {
    this.count = count;
    this.remember = remember;
    this.onChange = onChange;
    this.open = false;
    this.index = 0;
    this.seen = seen;
  }

  // The first visit shows the slides, once: the flag is set as they open, so a reload does not show them again.
  start() {
    if (!this.seen) this.show(0);
  }

  // About: from the first slide. Feedback: the last one.
  about() {
    this.show(0);
  }

  feedback() {
    this.show(FEEDBACK_SLIDE);
  }

  show(index) {
    this.index = Math.min(Math.max(index, 0), this.count - 1);
    this.open = true;
    this.seen = true;
    this.remember();
    this.onChange(true, this.index);
  }

  get last() {
    return this.index === this.count - 1;
  }

  // Next on the last slide closes them.
  next() {
    if (!this.open) return;
    if (this.last) {
      this.close();
      return;
    }
    this.index += 1;
    this.onChange(true, this.index);
  }

  back() {
    if (!this.open || this.index === 0) return;
    this.index -= 1;
    this.onChange(true, this.index);
  }

  close() {
    if (!this.open) return;
    this.open = false;
    this.onChange(false, this.index);
  }
}

// Which of `count` controls takes the focus after Tab (or Shift+Tab) from `at`, wrapping round; -1 when
// `at` is outside them, which sends the focus to the first, or the last for Shift+Tab.
export function trapFocus(count, at, shift) {
  if (count === 0) return -1;
  if (at < 0) return shift ? count - 1 : 0;
  return (at + (shift ? count - 1 : 1)) % count;
}
