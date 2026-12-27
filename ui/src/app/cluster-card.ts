// SPDX-License-Identifier: GPL-3.0-or-later

import { ChangeDetectionStrategy, Component, computed, input, output } from '@angular/core';
import { ClusterSettings, EffectControls, summaryOf } from './effect-controls';
import { Cluster } from './lighting';

/** The effect, color and speed of one cluster, with what the cluster is. */
@Component({
  selector: 'app-cluster-card',
  imports: [EffectControls],
  templateUrl: './cluster-card.html',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ClusterCard {
  readonly cluster = input.required<Cluster>();
  readonly settings = input.required<ClusterSettings>();
  readonly minPeriodMs = input.required<number>();
  readonly maxPeriodMs = input.required<number>();

  /** The settings after a choice of the user. */
  readonly settingsChange = output<ClusterSettings>();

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

  /** What the cluster shows, in a few words. */
  protected readonly summary = computed(() => summaryOf(this.settings()));
}
