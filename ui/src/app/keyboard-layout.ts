// SPDX-License-Identifier: GPL-3.0-or-later

/**
 * Where the keys of a full-size keyboard are, and which zone of the device
 * lights each of them.
 *
 * The zone of a key is its usage ID on the USB keyboard page minus 3, so
 * the key A with usage 4 is zone 1. The modifier keys, the media keys and
 * the G keys have zones of their own above that range.
 */

/** The two shapes the keys around Enter and the left Shift come in. */
export type Shape = 'ansi' | 'iso';

/** One key: its zone, where it is and how large, in units of one key. */
export interface Key {
  readonly zone: number;
  /**
   * The name of the key position as a web page knows it, for the keys
   * whose label depends on the layout the user types with.
   */
  readonly code: string | null;
  /** The label on a keyboard with the US layout. */
  readonly label: string;
  readonly x: number;
  readonly y: number;
  readonly w: number;
  readonly h: number;
}

/** Width and height of the whole keyboard, in units of one key. */
export const WIDTH = 24.5;
export const HEIGHT = 7.5;

/** Zone, code, label, then width and height where they are not 1. */
type Spec = readonly [zone: number, code: string | null, label: string, w?: number, h?: number];

/** An empty place of the given width. */
const gap = (w: number): Spec => [0, null, '', w];

/** Keys next to each other, from `x` to the right. */
function row(y: number, x: number, specs: readonly Spec[]): Key[] {
  const keys: Key[] = [];
  let at = x;
  for (const [zone, code, label, w = 1, h = 1] of specs) {
    if (zone !== 0) {
      keys.push({ zone, code, label, x: at, y, w, h });
    }
    at += w;
  }
  return keys;
}

const MAIN = 1.5;
const NAVIGATION = 17;
const NUMBER_PAD = 20.5;

const [TOP, FUNCTION, DIGITS, UPPER, HOME, LOWER, BOTTOM] = [0, 1.25, 2.5, 3.5, 4.5, 5.5, 6.5];

const SHARED: readonly Key[] = [
  ...row(TOP, 10, [[153, null, 'Light']]),
  ...row(TOP, NAVIGATION, [
    [158, null, 'Prev'],
    [155, null, 'Play'],
    [157, null, 'Next'],
    gap(0.5),
    [156, null, 'Mute'],
  ]),

  ...row(FUNCTION, MAIN, [
    [38, null, 'Esc'],
    gap(1),
    [55, null, 'F1'],
    [56, null, 'F2'],
    [57, null, 'F3'],
    [58, null, 'F4'],
    gap(0.5),
    [59, null, 'F5'],
    [60, null, 'F6'],
    [61, null, 'F7'],
    [62, null, 'F8'],
    gap(0.5),
    [63, null, 'F9'],
    [64, null, 'F10'],
    [65, null, 'F11'],
    [66, null, 'F12'],
  ]),
  ...row(FUNCTION, NAVIGATION, [
    [67, null, 'PrtSc'],
    [68, null, 'ScrLk'],
    [69, null, 'Pause'],
  ]),

  ...row(DIGITS, 0, [[180, null, 'G1']]),
  ...row(DIGITS, MAIN, [
    [50, 'Backquote', '`'],
    [27, 'Digit1', '1'],
    [28, 'Digit2', '2'],
    [29, 'Digit3', '3'],
    [30, 'Digit4', '4'],
    [31, 'Digit5', '5'],
    [32, 'Digit6', '6'],
    [33, 'Digit7', '7'],
    [34, 'Digit8', '8'],
    [35, 'Digit9', '9'],
    [36, 'Digit0', '0'],
    [42, 'Minus', '-'],
    [43, 'Equal', '='],
    [39, null, 'Back', 2],
  ]),
  ...row(DIGITS, NAVIGATION, [
    [70, null, 'Ins'],
    [71, null, 'Home'],
    [72, null, 'PgUp'],
  ]),
  ...row(DIGITS, NUMBER_PAD, [
    [80, null, 'Num'],
    [81, null, '/'],
    [82, null, '*'],
    [83, null, '-'],
  ]),

  ...row(UPPER, 0, [[181, null, 'G2']]),
  ...row(UPPER, MAIN, [
    [40, null, 'Tab', 1.5],
    [17, 'KeyQ', 'Q'],
    [23, 'KeyW', 'W'],
    [5, 'KeyE', 'E'],
    [18, 'KeyR', 'R'],
    [20, 'KeyT', 'T'],
    [25, 'KeyY', 'Y'],
    [21, 'KeyU', 'U'],
    [9, 'KeyI', 'I'],
    [15, 'KeyO', 'O'],
    [16, 'KeyP', 'P'],
    [44, 'BracketLeft', '['],
    [45, 'BracketRight', ']'],
  ]),
  ...row(UPPER, NAVIGATION, [
    [73, null, 'Del'],
    [74, null, 'End'],
    [75, null, 'PgDn'],
  ]),
  ...row(UPPER, NUMBER_PAD, [
    [92, null, '7'],
    [93, null, '8'],
    [94, null, '9'],
    [84, null, '+', 1, 2],
  ]),

  ...row(HOME, 0, [[182, null, 'G3']]),
  ...row(HOME, MAIN, [
    [54, null, 'Caps', 1.75],
    [1, 'KeyA', 'A'],
    [19, 'KeyS', 'S'],
    [4, 'KeyD', 'D'],
    [6, 'KeyF', 'F'],
    [7, 'KeyG', 'G'],
    [8, 'KeyH', 'H'],
    [10, 'KeyJ', 'J'],
    [11, 'KeyK', 'K'],
    [12, 'KeyL', 'L'],
    [48, 'Semicolon', ';'],
    [49, 'Quote', "'"],
  ]),
  ...row(HOME, NUMBER_PAD, [
    [89, null, '4'],
    [90, null, '5'],
    [91, null, '6'],
  ]),

  ...row(LOWER, 0, [[183, null, 'G4']]),
  ...row(LOWER, NAVIGATION, [gap(1), [79, null, 'Up']]),
  ...row(LOWER, NUMBER_PAD, [
    [86, null, '1'],
    [87, null, '2'],
    [88, null, '3'],
    [85, null, 'Enter', 1, 2],
  ]),

  ...row(BOTTOM, 0, [[184, null, 'G5']]),
  ...row(BOTTOM, MAIN, [
    [104, null, 'Ctrl', 1.25],
    [107, null, 'Win', 1.25],
    [106, null, 'Alt', 1.25],
    [41, null, 'Space', 6.25],
    [110, null, 'Alt', 1.25],
    [111, null, 'Win', 1.25],
    [98, null, 'Menu', 1.25],
    [108, null, 'Ctrl', 1.25],
  ]),
  ...row(BOTTOM, NAVIGATION, [
    [77, null, 'Left'],
    [78, null, 'Down'],
    [76, null, 'Right'],
  ]),
  ...row(BOTTOM, NUMBER_PAD, [
    [95, null, '0', 2],
    [96, null, '.'],
  ]),
];

/** The keys from Z to the right Shift, which both shapes have. */
const LOWER_LETTERS: readonly Spec[] = [
  [26, 'KeyZ', 'Z'],
  [24, 'KeyX', 'X'],
  [3, 'KeyC', 'C'],
  [22, 'KeyV', 'V'],
  [2, 'KeyB', 'B'],
  [14, 'KeyN', 'N'],
  [13, 'KeyM', 'M'],
  [51, 'Comma', ','],
  [52, 'Period', '.'],
  [53, 'Slash', '/'],
  [109, null, 'Shift', 2.75],
];

const ANSI: readonly Key[] = [
  ...row(UPPER, MAIN + 13.5, [[46, 'Backslash', '\\', 1.5]]),
  ...row(HOME, MAIN + 12.75, [[37, null, 'Enter', 2.25]]),
  ...row(LOWER, MAIN, [[105, null, 'Shift', 2.25], ...LOWER_LETTERS]),
];

const ISO: readonly Key[] = [
  // Enter is two rows high here, and the key left of it is in the home row.
  ...row(UPPER, MAIN + 13.75, [[37, null, 'Enter', 1.25, 2]]),
  ...row(HOME, MAIN + 12.75, [[47, 'Backslash', '#']]),
  ...row(LOWER, MAIN, [[105, null, 'Shift', 1.25], [97, 'IntlBackslash', '\\'], ...LOWER_LETTERS]),
];

/** The keys of a keyboard of the given shape. */
export function keysOf(shape: Shape): readonly Key[] {
  return [...SHARED, ...(shape === 'iso' ? ISO : ANSI)];
}
