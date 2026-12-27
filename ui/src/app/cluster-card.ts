// SPDX-License-Identifier: GPL-3.0-or-later

import { ChangeDetectionStrategy, Component, computed, input, output } from '@angular/core';
import { PRESETS } from './colors';
import { Cluster, Effect, EffectKind } from './lighting';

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

/** The effect, color and speed of one cluster. */
@Component({
  selector: 'app-cluster-card',
  templateUrl: './cluster-card.html',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ClusterCard {
  readonly cluster = input.required<Cluster>();
  readonly settings = input.required<ClusterSettings>();
  readonly minPeriodMs = input.required<number>();
  readonly maxPeriodMs = input.required<number>();
  readonly disabled = input(false);

  /** The settings after a choice of the user. */
  readonly settingsChange = output<ClusterSettings>();

  protected readonly presets = PRESETS;

  protected readonly title = computed(() => {
    const cluster = this.cluster();
    switch (cluster.location) {
      case 'primary':
        return 'Keys';
      case 'logo':
        return 'Logo';
      case 'other':
        return `Zone ${cluster.index + 1}`;
    }
  });

  protected readonly kinds = computed(() =>
    this.cluster().effects.map((kind) => ({ kind, label: LABELS[kind] })),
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
