// SPDX-License-Identifier: GPL-3.0-or-later

import { ChangeDetectionStrategy, Component, computed, input, output } from '@angular/core';
import { PRESETS, colorName } from './colors';
import { Effect, EffectKind } from './lighting';

/** What the user chose for one cluster. */
export interface ClusterSettings {
  /** The effect that is shown, or `null` while the device shows its own. */
  readonly kind: EffectKind | null;
  /** Color for the effects that have one, as `#rrggbb`. */
  readonly color: string;
  /** Length of one run of an animated effect, in milliseconds. */
  readonly periodMs: number;
}

/**
 * The settings that show `effect` as chosen. What the effect does not have
 * is taken from `rest`.
 */
export function settingsOf(
  effect: Effect,
  rest: Pick<ClusterSettings, 'color' | 'periodMs'>,
): ClusterSettings {
  switch (effect.kind) {
    case 'off':
      return { ...rest, kind: 'off' };
    case 'static':
      return { ...rest, kind: 'static', color: effect.color };
    case 'breathe':
      return { kind: 'breathe', color: effect.color, periodMs: effect.periodMs };
    case 'cycle':
      return { ...rest, kind: 'cycle', periodMs: effect.periodMs };
  }
}

/** The effect that `settings` describe, or `null` if none is chosen. */
export function effectOf(settings: ClusterSettings): Effect | null {
  switch (settings.kind) {
    case null:
      return null;
    case 'off':
      return { kind: 'off' };
    case 'static':
      return { kind: 'static', color: settings.color };
    case 'breathe':
      return { kind: 'breathe', color: settings.color, periodMs: settings.periodMs };
    case 'cycle':
      return { kind: 'cycle', periodMs: settings.periodMs };
  }
}

const LABELS: Record<EffectKind, string> = {
  off: 'Off',
  static: 'Static',
  breathe: 'Breathe',
  cycle: 'Cycle',
};

/** What `settings` show, in a few words: `Static, blue`. */
export function summaryOf(settings: ClusterSettings): string {
  switch (settings.kind) {
    case null:
      return 'Lighting of the device';
    case 'static':
    case 'breathe':
      return `${LABELS[settings.kind]}, ${colorName(settings.color)}`;
    case 'off':
    case 'cycle':
      return LABELS[settings.kind];
  }
}

/** The effect, color and speed of one cluster, without a frame around them. */
@Component({
  selector: 'app-effect-controls',
  templateUrl: './effect-controls.html',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class EffectControls {
  /** What the lights are called, for those who do not see where the controls are. */
  readonly name = input.required<string>();
  /** The effects the cluster can show. */
  readonly kinds = input.required<readonly EffectKind[]>();
  readonly settings = input.required<ClusterSettings>();
  readonly minPeriodMs = input.required<number>();
  readonly maxPeriodMs = input.required<number>();

  /** The settings after a choice of the user. */
  readonly settingsChange = output<ClusterSettings>();

  protected readonly presets = PRESETS;

  protected readonly options = computed(() =>
    this.kinds().map((kind) => ({ kind, label: LABELS[kind] })),
  );

  protected readonly hasColor = computed(() => {
    const kind = this.settings().kind;
    return kind === 'static' || kind === 'breathe';
  });

  protected readonly hasPeriod = computed(() => {
    const kind = this.settings().kind;
    return kind === 'breathe' || kind === 'cycle';
  });

  protected readonly periodSeconds = computed(() => (this.settings().periodMs / 1000).toFixed(1));

  protected choose(kind: EffectKind): void {
    this.settingsChange.emit({ ...this.settings(), kind });
  }

  protected chooseColor(color: string): void {
    this.settingsChange.emit({ ...this.settings(), color: color.toLowerCase() });
  }

  protected choosePeriod(text: string): void {
    const periodMs = Number.parseInt(text, 10);
    if (Number.isFinite(periodMs)) {
      this.settingsChange.emit({ ...this.settings(), periodMs });
    }
  }
}
