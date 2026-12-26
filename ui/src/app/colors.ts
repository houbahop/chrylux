// SPDX-License-Identifier: GPL-3.0-or-later

/** A color the user can pick with one click. */
export interface Preset {
  readonly name: string;
  /** As `#rrggbb`. */
  readonly color: string;
}

export const PRESETS: readonly Preset[] = [
  { name: 'Red', color: '#ff3b30' },
  { name: 'Orange', color: '#ff9500' },
  { name: 'Yellow', color: '#ffd23f' },
  { name: 'Green', color: '#34c759' },
  { name: 'Teal', color: '#00c7be' },
  { name: 'Blue', color: '#0a84ff' },
  { name: 'Purple', color: '#bf5af2' },
  { name: 'White', color: '#ffffff' },
];

/** The color of a light that is switched off. */
export const OFF = '#000000';

/** Whether dark text reads better than light text on `color`, given as `#rrggbb`. */
export function isLight(color: string): boolean {
  const value = Number.parseInt(color.slice(1), 16);
  if (!Number.isFinite(value)) {
    return false;
  }
  const red = (value >> 16) & 0xff;
  const green = (value >> 8) & 0xff;
  const blue = value & 0xff;
  // Perceived brightness, from 0 to 255.
  return 0.299 * red + 0.587 * green + 0.114 * blue > 140;
}
