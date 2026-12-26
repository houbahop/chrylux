// SPDX-License-Identifier: GPL-3.0-or-later

import { ChangeDetectionStrategy, Component, computed, inject, signal } from '@angular/core';
import { ClusterCard, ClusterSettings, effectOf } from './cluster-card';
import { Cluster, Device, DeviceEntry, DeviceState, Lighting, toCommandError } from './lighting';

/** Where the application is in finding a device. */
type Phase = 'scanning' | 'empty' | 'ready';

const DEFAULT_COLOR = '#ffd23f';
const DEFAULT_PERIOD_MS = 5000;

@Component({
  selector: 'app-root',
  imports: [ClusterCard],
  templateUrl: './app.html',
  changeDetection: ChangeDetectionStrategy.OnPush,
  host: {
    '(window:focus)': 'refresh()',
  },
})
export class App {
  private readonly lighting = inject(Lighting);

  protected readonly phase = signal<Phase>('scanning');
  protected readonly devices = signal<readonly DeviceEntry[]>([]);
  protected readonly selectedId = signal<number | null>(null);
  protected readonly device = signal<Device | null>(null);
  protected readonly state = signal<DeviceState | null>(null);
  protected readonly settings = signal<ReadonlyMap<number, ClusterSettings>>(new Map());
  protected readonly busy = signal(false);

  /** Counts the commands that were started, to tell an old state from a new one. */
  private commands = 0;
  protected readonly error = signal<string | null>(null);

  protected readonly hostInControl = computed(() => this.state()?.hostInControl ?? false);

  /** The clusters of the open device, the keys first. */
  protected readonly clusters = computed(() => {
    const clusters = [...(this.device()?.clusters ?? [])];
    const rank = (location: Cluster['location']) => (location === 'primary' ? 0 : 1);
    return clusters.sort((a, b) => rank(a.location) - rank(b.location) || a.index - b.index);
  });

  constructor() {
    void this.scan();
  }

  /** Looks for devices and opens the first one. */
  protected async scan(): Promise<void> {
    this.phase.set('scanning');
    this.device.set(null);
    this.state.set(null);
    await this.run(async () => {
      const devices = await this.lighting.scan();
      this.devices.set(devices);
      const first = devices[0];
      if (first === undefined) {
        this.selectedId.set(null);
        return;
      }
      await this.openDevice(first.id);
    });
    this.phase.set(this.device() === null ? 'empty' : 'ready');
  }

  /** Opens another device of the last scan. */
  protected async select(text: string): Promise<void> {
    const id = Number.parseInt(text, 10);
    if (!Number.isFinite(id) || id === this.selectedId()) {
      return;
    }
    await this.run(() => this.openDevice(id));
    this.phase.set(this.device() === null ? 'empty' : 'ready');
  }

  protected async setBrightness(slider: HTMLInputElement): Promise<void> {
    const value = Number.parseInt(slider.value, 10);
    if (!Number.isFinite(value)) {
      return;
    }
    await this.run(async () => {
      await this.lighting.setBrightness(value);
    });
    await this.refresh();
    // The slider is where the user left it. If the device did not take the
    // value, the state is the same as before and would not move it back.
    const confirmed = this.state()?.brightness;
    if (confirmed !== null && confirmed !== undefined) {
      slider.value = String(confirmed);
    }
  }

  protected settingsFor(cluster: number): ClusterSettings {
    return (
      this.settings().get(cluster) ?? {
        kind: null,
        color: DEFAULT_COLOR,
        periodMs: DEFAULT_PERIOD_MS,
      }
    );
  }

  /** Keeps what the user chose for a cluster and shows it on the device. */
  protected async apply(cluster: number, chosen: ClusterSettings): Promise<void> {
    const effect = effectOf(chosen);
    if (effect === null) {
      return;
    }
    const before = this.settings();
    this.settings.set(new Map(before).set(cluster, chosen));
    const shown = await this.run(async () => {
      const { tookControl } = await this.lighting.showEffect(cluster, effect);
      if (tookControl) {
        // The device had the lighting, also if this window did not know:
        // what was chosen for the other clusters is no longer shown there.
        this.clearEffects(cluster);
      }
    });
    if (!shown) {
      this.settings.set(before);
    }
    await this.refresh();
  }

  protected async handBack(): Promise<void> {
    await this.run(() => this.lighting.handBack());
    await this.refresh();
  }

  /**
   * Reads the state of the device again. The device can change it on its
   * own, for example when it was switched off and on.
   */
  protected async refresh(): Promise<void> {
    if (this.device() === null || this.busy()) {
      return;
    }
    const asked = this.commands;
    try {
      const state = await this.lighting.state();
      // A command that started in the meantime made this answer old: it
      // says how the device was before the command. The command asks for
      // the state again when it is done.
      if (asked === this.commands) {
        this.setState(state);
      }
    } catch (reason) {
      if (asked === this.commands) {
        this.error.set(toCommandError(reason).message);
      }
    }
  }

  protected dismissError(): void {
    this.error.set(null);
  }

  private async openDevice(id: number): Promise<void> {
    this.device.set(null);
    this.state.set(null);
    this.settings.set(new Map());
    this.selectedId.set(id);
    const device = await this.lighting.open(id);
    this.device.set(device);
    this.setState(device.state);
  }

  private setState(state: DeviceState): void {
    this.state.set(state);
    if (!state.hostInControl) {
      // The device shows its own lighting, so no effect counts as chosen.
      this.clearEffects(null);
    }
  }

  /** Forgets the chosen effect of every cluster, except the one given. */
  private clearEffects(except: number | null): void {
    const cleared = new Map<number, ClusterSettings>();
    for (const [cluster, chosen] of this.settings()) {
      cleared.set(cluster, cluster === except ? chosen : { ...chosen, kind: null });
    }
    this.settings.set(cleared);
  }

  /** Runs one command at a time and shows its error. Returns whether it succeeded. */
  private async run(command: () => Promise<void>): Promise<boolean> {
    if (this.busy()) {
      return false;
    }
    this.busy.set(true);
    this.commands += 1;
    this.error.set(null);
    try {
      await command();
      return true;
    } catch (reason) {
      this.error.set(toCommandError(reason).message);
      return false;
    } finally {
      this.busy.set(false);
    }
  }
}
