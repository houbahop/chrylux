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

/** The color of a key in a picture of keys that show nothing of the application. */
export const UNLIT = '#1a1e28';

/**
 * A color of the rainbow as `#rrggbb`. `place` says how far along the
 * rainbow it is, from 0 to 1.
 */
export function rainbow(place: number): string {
  const sixth = Math.min(Math.max(place, 0), 1) * 6;
  const rise = sixth % 1;
  const fall = 1 - rise;
  const sixths: readonly (readonly number[])[] = [
    [1, rise, 0],
    [fall, 1, 0],
    [0, 1, rise],
    [0, fall, 1],
    [rise, 0, 1],
    [1, 0, fall],
  ];
  const shares = sixths[Math.floor(sixth) % 6] ?? [1, 0, 0];
  const hex = (share: number) =>
    Math.round(share * 255)
      .toString(16)
      .padStart(2, '0');
  return `#${shares.map(hex).join('')}`;
}

/** What a color is called: the name of its preset, or the color itself. */
export function colorName(color: string): string {
  if (color === OFF) {
    return 'off';
  }
  return PRESETS.find((preset) => preset.color === color)?.name.toLowerCase() ?? color;
}

/**
 * Whether black text reads better than white text on `color`, given as
 * `#rrggbb`.
 *
 * The measure is the contrast ratio of WCAG 2. With the better of the two,
 * the ratio is at least 4.5 on every color.
 */
export function isLight(color: string): boolean {
  const value = Number.parseInt(color.slice(1), 16);
  if (!Number.isFinite(value)) {
    return false;
  }
  const linear = (channel: number) => {
    const share = channel / 255;
    return share <= 0.04045 ? share / 12.92 : ((share + 0.055) / 1.055) ** 2.4;
  };
  const luminance =
    0.2126 * linear((value >> 16) & 0xff) +
    0.7152 * linear((value >> 8) & 0xff) +
    0.0722 * linear(value & 0xff);
  // Above this, the contrast to black is higher than the contrast to white.
  return luminance > 0.179;
}
