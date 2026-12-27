// SPDX-License-Identifier: GPL-3.0-or-later

import {
  ChangeDetectionStrategy,
  Component,
  computed,
  input,
  linkedSignal,
  output,
  signal,
} from '@angular/core';
import { OFF, PRESETS, Preset, UNLIT, colorName, isLight, rainbow } from './colors';
import { ClusterSettings, EffectControls, summaryOf } from './effect-controls';
import { HEIGHT, Shape, WIDTH, ZONES, keysOf, nameOf } from './keyboard-layout';
import { Cluster } from './lighting';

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

/** The two things keys can show: one effect on all of them, or a color each. */
type Side = 'effect' | 'colors';

/** The color a key has in the picture of an effect. `place` is where the key is, from 0 to 1. */
function effectColor(settings: ClusterSettings, place: number): string {
  switch (settings.kind) {
    case null:
      return UNLIT;
    case 'off':
      return OFF;
    case 'static':
    case 'breathe':
      return settings.color;
    case 'cycle':
      return rainbow(place);
  }
}

/**
 * What the keys show, on a picture of the keyboard: one effect on all of
 * them, or a color for every key, chosen by clicking on the picture.
 *
 * Keys show one of the two and never both, so the card has two sides. It
 * marks the side that the keys show, and it turns to that side when the
 * keys show the other one. Looking at the other side changes nothing on
 * the device: a choice made there does.
 */
@Component({
  selector: 'app-keys-card',
  imports: [EffectControls],
  templateUrl: './keys-card.html',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeysCard {
  /** The cluster of the keys, which takes effects. `null` if the device has none. */
  readonly cluster = input<Cluster | null>(null);
  /** The effect that was chosen for the keys. */
  readonly settings = input.required<ClusterSettings>();
  readonly minPeriodMs = input.required<number>();
  readonly maxPeriodMs = input.required<number>();
  /** The zones the device has. Keys with other zones cannot be chosen. */
  readonly zones = input.required<readonly number[]>();
  /** The color of each zone, as `#rrggbb`. A zone without one is off. */
  readonly colors = input.required<ReadonlyMap<number, string>>();
  /** Whether the device shows these colors at the moment. */
  readonly colorsActive = input(false);

  /** The effect of the keys after a choice of the user. */
  readonly settingsChange = output<ClusterSettings>();
  /** The colors of all keys after a choice of the user. */
  readonly colorsChange = output<ReadonlyMap<number, string>>();

  protected readonly sides: readonly { readonly side: Side; readonly label: string }[] = [
    { side: 'effect', label: 'Effect' },
    { side: 'colors', label: 'Key colors' },
  ];

  /** The side that the keys show. `null` while they show nothing of the application. */
  protected readonly active = computed<Side | null>(() => {
    if (this.colorsActive()) {
      return 'colors';
    }
    return this.cluster() !== null && this.settings().kind !== null ? 'effect' : null;
  });

  /**
   * The side the user looks at. It follows what the keys show, and stays
   * where it is while they show nothing of the application.
   */
  protected readonly chosenSide = linkedSignal<Side | null, Side>({
    source: this.active,
    computation: (active, before) => active ?? before?.value ?? 'effect',
  });

  /** The side whose controls are shown: keys without a cluster have colors only. */
  protected readonly side = computed<Side>(() =>
    this.cluster() === null ? 'colors' : this.chosenSide(),
  );

  /** What the keys show, for the side the user looks at. */
  protected readonly note = computed(() => {
    const active = this.active();
    if (this.side() === 'effect') {
      switch (active) {
        case 'effect':
          return `The keys show this effect: ${summaryOf(this.settings()).toLowerCase()}.`;
        case 'colors':
          return 'The keys show their colors. An effect chosen here takes their place.';
        case null:
          return 'The device shows its own lighting on the keys.';
      }
    }
    switch (active) {
      case 'colors':
        return 'The keys show these colors. Pick a color, then click a key to change it.';
      case 'effect':
        return 'The keys show an effect. Pick a color, then click a key: these colors take its place.';
      case null:
        return 'Pick a color, then click a key to give it that color.';
    }
  });

  protected readonly presets: readonly Preset[] = [...PRESETS, { name: 'Off', color: OFF }];
  protected readonly shapes: readonly { readonly shape: Shape; readonly label: string }[] = [
    { shape: 'ansi', label: 'ANSI' },
    { shape: 'iso', label: 'ISO' },
  ];

  /** The color the next click gives to a key. */
  protected readonly paint = signal(PRESETS[0]?.color ?? OFF);
  protected readonly shape = signal<Shape>(storedShape() ?? 'ansi');
  private readonly labels = signal<ReadonlyMap<string, string>>(new Map());

  /**
   * The keys of the picture. On the side of the colors each has its own
   * and can be clicked. On the side of the effect all of them show the
   * effect, as far as a picture that stands still can. Without an effect
   * they show there what the keys show: their colors, or nothing of the
   * application.
   */
  protected readonly keys = computed(() => {
    const present = new Set(this.zones());
    const colors = this.colors();
    const labels = this.labels();
    const settings = this.settings();
    const painted = this.side() === 'colors';
    const single = painted || (settings.kind === null && this.colorsActive());
    return keysOf(this.shape()).map((key) => {
      const color = single
        ? (colors.get(key.zone) ?? OFF)
        : effectColor(settings, (key.x + key.w / 2) / WIDTH);
      const typed = key.code === null ? undefined : labels.get(key.code);
      const label =
        typed === undefined ? key.label : typed.length === 1 ? typed.toUpperCase() : typed;
      const has = present.has(key.zone);
      return {
        zone: key.zone,
        label,
        /** For those who do not see where the key is. */
        name: `${nameOf(key.zone) ?? label}, ${colorName(color)}`,
        left: (key.x / WIDTH) * 100,
        top: (key.y / HEIGHT) * 100,
        width: (key.w / WIDTH) * 100,
        height: (key.h / HEIGHT) * 100,
        /** Whether a click gives the key a color. */
        paintable: painted && has,
        /** Whether the device lacks the key, which the picture shows pale. */
        missing: !has,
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
