// SPDX-License-Identifier: GPL-3.0-or-later

import { ChangeDetectionStrategy, Component, computed, input, output, signal } from '@angular/core';
import { OFF, PRESETS, Preset, colorName, isLight } from './colors';
import { HEIGHT, Shape, WIDTH, ZONES, keysOf, nameOf } from './keyboard-layout';

/** Where the chosen shape of the keyboard is kept between starts. */
const SHAPE_KEY = 'chrylux.keyboard-shape';

/** The part of the browser that knows the layout the user types with. */
interface LayoutSource {
  getLayoutMap?: () => Promise<Iterable<[string, string]>>;
}

/** The labels of the layout the user types with, by key position. Empty if unknown. */
async function layoutLabels(): Promise<ReadonlyMap<string, string>> {
  const keyboard = (navigator as Navigator & { keyboard?: LayoutSource }).keyboard;
  if (keyboard?.getLayoutMap === undefined) {
    return new Map();
  }
  try {
    return new Map(await keyboard.getLayoutMap());
  } catch {
    return new Map();
  }
}

function storedShape(): Shape | null {
  try {
    const stored = localStorage.getItem(SHAPE_KEY);
    return stored === 'ansi' || stored === 'iso' ? stored : null;
  } catch {
    return null;
  }
}

/** A color for every key, chosen by clicking on a picture of the keyboard. */
@Component({
  selector: 'app-key-colors',
  templateUrl: './key-colors.html',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeyColors {
  /** The zones the device has. Keys with other zones cannot be chosen. */
  readonly zones = input.required<readonly number[]>();
  /** The color of each zone, as `#rrggbb`. A zone without one is off. */
  readonly colors = input.required<ReadonlyMap<number, string>>();
  /** Whether the device shows these colors at the moment. */
  readonly active = input(false);
  readonly disabled = input(false);

  /** The colors of all keys after a choice of the user. */
  readonly colorsChange = output<ReadonlyMap<number, string>>();

  protected readonly presets: readonly Preset[] = [...PRESETS, { name: 'Off', color: OFF }];
  protected readonly shapes: readonly { readonly shape: Shape; readonly label: string }[] = [
    { shape: 'ansi', label: 'ANSI' },
    { shape: 'iso', label: 'ISO' },
  ];

  /** The color the next click gives to a key. */
  protected readonly paint = signal(PRESETS[0]?.color ?? OFF);
  protected readonly shape = signal<Shape>(storedShape() ?? 'ansi');
  private readonly labels = signal<ReadonlyMap<string, string>>(new Map());

  protected readonly keys = computed(() => {
    const present = new Set(this.zones());
    const colors = this.colors();
    const labels = this.labels();
    return keysOf(this.shape()).map((key) => {
      const color = colors.get(key.zone) ?? OFF;
      const typed = key.code === null ? undefined : labels.get(key.code);
      const label =
        typed === undefined ? key.label : typed.length === 1 ? typed.toUpperCase() : typed;
      return {
        zone: key.zone,
        label,
        /** For those who do not see where the key is. */
        name: `${nameOf(key.zone) ?? label}, ${colorName(color)}`,
        left: (key.x / WIDTH) * 100,
        top: (key.y / HEIGHT) * 100,
        width: (key.w / WIDTH) * 100,
        height: (key.h / HEIGHT) * 100,
        present: present.has(key.zone),
        color,
        light: isLight(color),
      };
    });
  });

  /**
   * The zones that get a color: those of the picture, in either shape, that
   * the device has. A key that only the other shape shows keeps its color.
   */
  private readonly paintable = computed(() => this.zones().filter((zone) => ZONES.has(zone)));

  constructor() {
    void this.readLayout();
  }

  protected choosePaint(color: string): void {
    this.paint.set(color.toLowerCase());
  }

  protected chooseShape(shape: Shape): void {
    this.shape.set(shape);
    try {
      localStorage.setItem(SHAPE_KEY, shape);
    } catch {
      // Without storage the choice lasts until the application is closed.
    }
  }

  /** Gives one key the chosen color. */
  protected paintKey(zone: number): void {
    this.emit((current) => (current === zone ? this.paint() : null));
  }

  /** Gives every key the chosen color. */
  protected paintAll(): void {
    this.emit(() => this.paint());
  }

  /**
   * Sends the colors of all keys the device has. `change` says the new
   * color of a zone, or `null` to keep the one it has.
   */
  private emit(change: (zone: number) => string | null): void {
    const before = this.colors();
    const after = new Map<number, string>();
    for (const zone of this.paintable()) {
      after.set(zone, change(zone) ?? before.get(zone) ?? OFF);
    }
    this.colorsChange.emit(after);
  }

  /**
   * Takes the labels from the layout the user types with. A layout that is
   * not the US one comes with the ISO shape more often than not, so that
   * shape is shown unless the user has chosen one.
   */
  private async readLayout(): Promise<void> {
    const labels = await layoutLabels();
    this.labels.set(labels);
    if (storedShape() !== null) {
      return;
    }
    const differs = keysOf('ansi').some((key) => {
      const typed = key.code === null ? undefined : labels.get(key.code);
      return typed !== undefined && typed.toUpperCase() !== key.label;
    });
    if (differs) {
      this.shape.set('iso');
    }
  }
}
