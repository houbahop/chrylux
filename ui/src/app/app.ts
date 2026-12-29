// SPDX-License-Identifier: GPL-3.0-or-later

import { ChangeDetectionStrategy, Component, computed, inject, signal } from '@angular/core';
import { ClusterCard } from './cluster-card';
import { DeviceRow, DevicesCard } from './devices-card';
import { ClusterSettings, effectOf, settingsOf } from './effect-controls';
import { KeysCard } from './keys-card';
import {
  Battery,
  Cluster,
  Device,
  DeviceAbout,
  DeviceEntry,
  DeviceState,
  FirmwarePart,
  KnownDevice,
  Lighting,
  ShownLighting,
  toCommandError,
} from './lighting';

/** The errors that say that no device is open any more. */
const GONE: ReadonlySet<string> = new Set(['device_changed', 'no_device_open']);

/** The error for a device that the last scan no longer vouches for. */
const UNKNOWN_DEVICE = 'unknown_device';

/** How often the window asks whether a scan is due, in milliseconds. */
const ASK_FOR_SCAN_EVERY = 2000;

/** The most brightness levels that are offered as a button each. */
const MOST_STEPS = 8;

/** Where the application is in finding a device. */
type Phase = 'scanning' | 'opening' | 'empty' | 'ready';

/**
 * What the user asked of one control. The device takes one command at a
 * time, so a wish waits while another is sent. A newer wish for the same
 * control takes its place until then.
 */
interface Wish {
  readonly send: () => Promise<void>;
  /** Puts the window back to how it was, for when the device refuses. */
  readonly undo?: () => void;
  /** Runs when the state of the device has been read again after sending. */
  readonly settled?: () => void;
}

/** The controls a wish can be for. The functions name one for each profile, device or cluster. */
const DEVICE = 'device';
const CONTROL = 'control';
const BRIGHTNESS = 'brightness';
const KEYS = 'keys';
const SHOW_PROFILE = 'show profile';
const ABOUT = 'about';
const saveOf = (profile: string) => `save profile ${profile}`;
const deleteOf = (profile: string) => `delete profile ${profile}`;
const FORGET = 'forget device ';
const forgetOf = (device: string) => `${FORGET}${device}`;
const effectOn = (cluster: number) => `effect ${cluster}`;

const DEFAULT_COLOR = '#ffd23f';
const DEFAULT_PERIOD_MS = 5000;

@Component({
  selector: 'app-root',
  imports: [ClusterCard, DevicesCard, KeysCard],
  templateUrl: './app.html',
  changeDetection: ChangeDetectionStrategy.OnPush,
  host: {
    '(window:focus)': 'onFocus()',
  },
})
export class App {
  private readonly lighting = inject(Lighting);

  protected readonly phase = signal<Phase>('scanning');
  protected readonly devices = signal<readonly DeviceEntry[]>([]);
  protected readonly selectedId = signal<number | null>(null);
  /** The devices that lighting or profiles are kept for, connected or not. */
  private readonly known = signal<readonly KnownDevice[]>([]);
  /**
   * The device the application core has open, as far as the window knows.
   * The window can show none of it while another device is being opened.
   */
  private opened: { readonly device: Device; readonly id: number } | null = null;
  protected readonly device = signal<Device | null>(null);
  protected readonly state = signal<DeviceState | null>(null);
  protected readonly settings = signal<ReadonlyMap<number, ClusterSettings>>(new Map());
  /** The color the user gave each key, by zone. */
  protected readonly keyColors = signal<ReadonlyMap<number, string>>(new Map());
  /**
   * What closing the window does, as the core says it in the address of
   * the page: `quit` where a hidden window could not be brought back,
   * `tray` where only the tray icon brings it back, and nothing where a
   * second start of the application does so as well.
   */
  protected readonly onClose = new URLSearchParams(globalThis.location.search).get('close');
  /** What the device reported about its battery and its firmware. */
  protected readonly about = signal<DeviceAbout | null>(null);
  /** The time of day at which that was read. */
  protected readonly aboutReadAt = signal('');
  /** Why the last read of it failed, if it did. */
  protected readonly aboutFailure = signal<string | null>(null);
  /** Whether the device shows the key colors at the moment. */
  protected readonly keysActive = signal(false);
  /** The names of the profiles of the open device. `null` if it has none to offer. */
  protected readonly profiles = signal<readonly string[] | null>(null);
  protected readonly error = signal<string | null>(null);

  /**
   * The effect each cluster shows, as far as the device confirmed one. The
   * settings above run ahead of it while a choice waits to be sent.
   */
  private readonly confirmed = new Map<number, ClusterSettings>();
  private confirmedKeyColors: ReadonlyMap<number, string> = new Map();

  /** What waits to be sent, by control, in the order it was asked for. */
  private readonly wishes = new Map<string, Wish>();
  /** Whether wishes are being sent at the moment. */
  private busy = false;
  /** Ends when everything that was asked for is sent and the state is read. */
  private sending: Promise<void> = Promise.resolve();
  /** Counts the commands that were started, to tell an old state from a new one. */
  private commands = 0;

  /** Whether no device is open because one is looked for or being opened. */
  protected readonly searching = computed(() => {
    const phase = this.phase();
    return phase === 'scanning' || phase === 'opening';
  });

  /**
   * The list of devices: the ones of the last scan first, then the ones
   * that are not connected and have lighting or profiles kept for them.
   */
  protected readonly deviceRows = computed<readonly DeviceRow[]>(() => {
    const devices = this.devices();
    const known = this.known();
    const connected = devices.map(({ id, name }) => {
      const kept = known.find((device) => device.name === name);
      return {
        key: `id ${id}`,
        name,
        id,
        hasLighting: kept?.hasLighting ?? false,
        profiles: kept?.profiles ?? 0,
      };
    });
    const others = known
      .filter(({ name }) => !devices.some((device) => device.name === name))
      .map((device) => ({ ...device, key: `name ${device.name}`, id: null }));
    return [...connected, ...others];
  });

  protected readonly hostInControl = computed(() => this.state()?.hostInControl ?? false);
  protected readonly suspended = computed(() => this.state()?.suspended ?? false);

  /** The profile that the device shows, and the one that it showed until a change. */
  protected readonly activeProfile = computed(() => this.state()?.activeProfile ?? null);
  protected readonly changedProfile = computed(() => this.state()?.changedProfile ?? null);

  /** The cluster that holds the keys, if the device has one. */
  protected readonly keys = computed(
    () => this.device()?.clusters.find((cluster) => cluster.location === 'primary') ?? null,
  );

  /** The index of that cluster, or `null`. */
  protected readonly keysCluster = computed(() => this.keys()?.index ?? null);

  /** Whether the keys take a color each, and so get the picture of the keyboard. */
  protected readonly keysPictured = computed(() => (this.device()?.keyZones.length ?? 0) > 0);

  /**
   * The clusters that get a card of their own, the keys first. The keys
   * are not among them if the picture of the keyboard has their effect.
   */
  protected readonly clusters = computed(() => {
    const pictured = this.keysPictured();
    const clusters = (this.device()?.clusters ?? []).filter(
      (cluster) => !pictured || cluster.location !== 'primary',
    );
    const rank = (location: Cluster['location']) => (location === 'primary' ? 0 : 1);
    return clusters.sort((a, b) => rank(a.location) - rank(b.location) || a.index - b.index);
  });

  /**
   * The brightness values the slider stops at. Empty if the device reports
   * no levels: then the slider takes every value of the range.
   */
  protected readonly levels = computed(() => {
    const levels = this.device()?.brightness?.levels ?? [];
    return levels.length > 1 ? levels : [];
  });

  /** The ends of the slider: places in the levels, or the range itself. */
  protected readonly sliderEnds = computed(() => {
    const range = this.device()?.brightness;
    const levels = this.levels();
    return levels.length > 0
      ? { min: 0, max: levels.length - 1 }
      : { min: range?.min ?? 0, max: range?.max ?? 0 };
  });

  /**
   * The brightness levels that are offered as a button each. Empty if the
   * device reports none or too many of them: the slider is shown then.
   */
  protected readonly steps = computed(() => {
    const levels = this.levels();
    return levels.length <= MOST_STEPS ? levels : [];
  });

  /** The level that is nearest to the brightness the device has. */
  protected readonly step = computed(() => this.levels()[this.sliderPlace()] ?? null);

  /** Where the slider stands for the brightness the device has. */
  protected readonly sliderPlace = computed(() => {
    const brightness = this.state()?.brightness ?? this.sliderEnds().min;
    const levels = this.levels();
    if (levels.length === 0) {
      return brightness;
    }
    // The nearest level: a device can keep a little less than it was sent.
    const distances = levels.map((level) => Math.abs(level - brightness));
    return distances.indexOf(Math.min(...distances));
  });

  constructor() {
    void this.scan();
    // For as long as the window lives, which is as long as the application.
    setInterval(() => void this.scanIfDue(), ASK_FOR_SCAN_EVERY);
  }

  /** The window is in front again: what it shows may be old. */
  protected async onFocus(): Promise<void> {
    if (!(await this.scanIfDue())) {
      await this.refresh();
    }
  }

  /**
   * Scans if the core says that the connection of a device changed, for
   * example from its receiver to a cable. Returns whether it did. Not
   * while something is being sent: that is asked again a moment later.
   */
  private async scanIfDue(): Promise<boolean> {
    if (this.busy || this.searching()) {
      return false;
    }
    try {
      if (!(await this.lighting.scanIsDue()) || this.busy || this.searching()) {
        return false;
      }
    } catch {
      // Asked again a moment later. An error of the scan itself is shown.
      return false;
    }
    await this.scan();
    return true;
  }

  /** Looks for devices and opens the first one. */
  protected async scan(): Promise<void> {
    this.phase.set('scanning');
    // A scan closes the device that is open.
    this.opened = null;
    this.device.set(null);
    this.state.set(null);
    this.dropDeviceWishes();
    await this.ask(DEVICE, {
      send: async () => {
        let devices: DeviceEntry[] = [];
        try {
          devices = await this.lighting.scan();
        } finally {
          // After a scan that failed, no device counts as connected.
          this.devices.set(devices);
          await this.readKnown();
        }
        const first = devices[0];
        if (first === undefined) {
          this.selectedId.set(null);
          return;
        }
        await this.openDevice(first.id);
      },
    });
    this.phase.set(this.device() === null ? 'empty' : 'ready');
    this.readAboutOfOpened();
  }

  /**
   * Reads which devices have lighting or profiles kept for them. If that
   * fails, the list stays as it was: it says nothing about a device.
   *
   * Read after every command, not only after a scan: keeping lighting for
   * one more device can cost the oldest one its place in the file.
   */
  private async readKnown(): Promise<void> {
    try {
      this.known.set(await this.lighting.knownDevices());
    } catch {
      // Read again after the next command.
    }
  }

  /**
   * Gives up what is kept for a device that is not connected. The core
   * refuses a device that the last scan found.
   */
  protected forgetDevice(name: string): void {
    void this.ask(forgetOf(name), {
      send: async () => {
        this.known.set(await this.lighting.forgetDevice(name));
      },
    });
  }

  /** Opens another device of the last scan. */
  protected async select(id: number): Promise<void> {
    if (!Number.isFinite(id) || id === this.selectedId() || this.searching()) {
      return;
    }
    // The controls of the device that was open go away at once, so that
    // nothing chosen on them can reach the other device.
    this.phase.set('opening');
    this.device.set(null);
    this.state.set(null);
    this.selectedId.set(id);
    this.dropDeviceWishes();
    await this.ask(DEVICE, {
      send: async () => {
        try {
          await this.openDevice(id);
        } catch (reason) {
          if (toCommandError(reason).code === UNKNOWN_DEVICE) {
            // The entry is of no use, and the device that was open before
            // still is: its controls come back.
            this.devices.set(this.devices().filter((entry) => entry.id !== id));
            this.device.set(this.opened?.device ?? null);
          }
          throw reason;
        }
      },
    });
    this.phase.set(this.device() === null ? 'empty' : 'ready');
    this.readAboutOfOpened();
  }

  protected setBrightness(slider: HTMLInputElement): void {
    const place = Number.parseInt(slider.value, 10);
    const levels = this.levels();
    const value = levels.length > 0 ? levels[place] : place;
    if (value === undefined || !Number.isFinite(value)) {
      return;
    }
    void this.ask(BRIGHTNESS, {
      send: () => this.lighting.setBrightness(value),
      // The slider is where the user left it. If the device kept its old
      // value, the state is the same as before and would not move it back.
      settled: () => {
        slider.value = String(this.sliderPlace());
      },
    });
  }

  /** Sets the brightness to one of the levels of the device. */
  protected chooseBrightness(value: number): void {
    const state = this.state();
    if (state === null) {
      return;
    }
    // The button is marked at once. The state that is read after sending
    // says what the device made of it. If the device refuses, the mark
    // goes back first, because that state may not be read either.
    const before = state.brightness;
    this.state.set({ ...state, brightness: value });
    void this.ask(BRIGHTNESS, {
      send: () => this.lighting.setBrightness(value),
      undo: () => {
        this.state.update((now) => (now === null ? now : { ...now, brightness: before }));
      },
    });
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
  protected apply(cluster: number, chosen: ClusterSettings): void {
    const effect = effectOf(chosen);
    if (effect === null) {
      return;
    }
    this.keep(cluster, chosen);
    void this.ask(effectOn(cluster), {
      send: async () => {
        const { tookControl } = await this.lighting.showEffect(cluster, effect);
        this.confirmed.set(cluster, chosen);
        if (tookControl) {
          // The device had the lighting, also if this window did not know:
          // what was chosen for the other clusters is no longer shown there.
          this.clearEffects(cluster);
        }
        if (tookControl || cluster === this.keysCluster()) {
          // An effect on the keys takes the place of their single colors.
          this.keysActive.set(false);
        }
      },
      // Back to what the cluster shows by now. That can be less than when
      // this was chosen: key colors or a new start may have come between.
      undo: () => this.keep(cluster, this.confirmed.get(cluster) ?? { ...chosen, kind: null }),
    });
  }

  /** Keeps what the user chose for the keys as a whole and shows it on the device. */
  protected applyToKeys(chosen: ClusterSettings): void {
    const keys = this.keysCluster();
    if (keys !== null) {
      this.apply(keys, chosen);
    }
  }

  /** Keeps the colors the user gave the keys and shows them on the device. */
  protected applyKeyColors(colors: ReadonlyMap<number, string>): void {
    this.keyColors.set(colors);
    void this.ask(KEYS, {
      send: async () => {
        const keys = [...colors].map(([zone, color]) => ({ zone, color }));
        const { tookControl } = await this.lighting.showKeyColors(keys);
        this.confirmedKeyColors = colors;
        this.keysActive.set(true);
        if (tookControl) {
          // The device had the lighting: every effect chosen before is gone.
          this.clearEffects(null);
        } else {
          // The single colors take the place of the effect on the keys.
          this.forgetEffect(this.keysCluster());
        }
      },
      // Back to what the keys show by now. That can be other colors than
      // when these were chosen: a profile may have come between.
      undo: () => this.keyColors.set(this.confirmedKeyColors),
    });
  }

  protected handBack(): void {
    void this.ask(CONTROL, { send: () => this.lighting.handBack() });
  }

  /** Keeps what the device shows as a profile with the name in `field`. */
  protected saveProfile(field: HTMLInputElement): void {
    const name = field.value.trim();
    if (name === '') {
      return;
    }
    // Each name is a wish of its own: one that waits does not give way to
    // the next name.
    void this.ask(saveOf(name), {
      send: async () => {
        this.profiles.set(await this.lighting.saveProfile(name));
        // The field may hold the next name by now.
        if (field.value.trim() === name) {
          field.value = '';
        }
      },
    });
  }

  /** Shows a profile on the device. The window follows what the device shows then. */
  protected showProfile(name: string): void {
    void this.ask(SHOW_PROFILE, {
      send: async () => {
        const device = this.device();
        const { shown, failure } = await this.lighting.showProfile(name);
        if (device !== null) {
          this.adopt(shown, device);
        }
        if (failure !== null) {
          // The controls show what the device confirmed, next to the reason.
          throw failure;
        }
      },
    });
  }

  protected deleteProfile(name: string): void {
    void this.ask(deleteOf(name), {
      send: async () => {
        this.profiles.set(await this.lighting.deleteProfile(name));
      },
    });
  }

  /**
   * Reads the battery and the firmware of the device. This is done when a
   * device is opened and when the user asks, and not on a timer: a
   * wireless device stays awake while it is asked.
   *
   * A failure is shown next to what was read before and not as an error
   * of the window, unless the device is no longer the open one.
   */
  protected readAbout(): void {
    void this.ask(ABOUT, {
      send: async () => {
        try {
          const about = await this.lighting.about();
          this.about.set(about);
          this.aboutReadAt.set(
            new Date().toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }),
          );
          this.aboutFailure.set(null);
        } catch (reason) {
          const { code, message } = toCommandError(reason);
          if (GONE.has(code)) {
            throw reason;
          }
          this.aboutFailure.set(message);
        }
      },
    });
  }

  private readAboutOfOpened(): void {
    if (this.device() !== null) {
      this.readAbout();
    }
  }

  /**
   * How full a battery is, in whole percent from 0 to 100, or `null` where
   * the core gave no estimate.
   */
  protected batteryPercent({ percent }: Battery): number | null {
    if (typeof percent !== 'number' || !Number.isFinite(percent)) {
      return null;
    }
    return Math.round(Math.min(100, Math.max(0, percent)));
  }

  /** What is written into the bar of a battery. */
  protected batteryLevel(battery: Battery): string {
    const percent = this.batteryPercent(battery);
    if (battery.supply === 'full') {
      return 'Full';
    }
    if (percent !== null) {
      return `${percent} %`;
    }
    return battery.supply === 'charging' ? 'Charging' : 'No estimate';
  }

  /** The bar of a battery in words, for a screen reader and as its tooltip. */
  protected batteryLevelLabel(battery: Battery): string {
    const percent = this.batteryPercent(battery);
    if (battery.supply === 'full') {
      return 'Battery full';
    }
    if (percent !== null) {
      return `Battery about ${percent} % full, estimated from its voltage`;
    }
    return battery.supply === 'charging'
      ? 'Battery charging, no estimate of how full it is'
      : 'No estimate of how full the battery is';
  }

  /** The color of the filled part of the bar: by how much is left. */
  protected batteryFill(battery: Battery): string {
    const percent = this.batteryPercent(battery) ?? 0;
    if (percent < 15) {
      return 'bg-red-700';
    }
    return percent <= 30 ? 'bg-amber-700' : 'bg-green-700';
  }

  /** A battery as text, such as `3.79 V, on battery`. */
  protected batteryText({ millivolts, supply }: Battery): string {
    const supplies: Record<Battery['supply'], string> = {
      battery: 'on battery',
      charging: 'charging',
      full: 'full, on power from outside',
      notCharging: 'on power from outside, not charging',
      unknown: 'on power from outside',
    };
    return `${(millivolts / 1000).toFixed(2)} V, ${supplies[supply] ?? supplies.unknown}`;
  }

  /** What a part of a device is, as the label of its line. */
  protected partLabel(kind: FirmwarePart['kind']): string {
    const labels: Record<FirmwarePart['kind'], string> = {
      application: 'Firmware',
      bootloader: 'Bootloader',
      hardware: 'Hardware',
      other: 'Other part',
    };
    return labels[kind] ?? labels.other;
  }

  /**
   * Reads the state of the device again. The device can change it on its
   * own, for example when it was switched off and on.
   */
  protected async refresh(): Promise<void> {
    if (this.device() === null || this.busy) {
      return;
    }
    const asked = this.commands;
    try {
      const state = await this.lighting.state();
      // A command that started in the meantime made this answer old: it
      // says how the device was before the command. The state is read
      // again when the command is done.
      if (asked === this.commands) {
        this.setState(state);
      }
    } catch (reason) {
      if (asked === this.commands) {
        this.fail(reason);
      }
    }
  }

  /**
   * Ends the application. It does not wait for what is being sent: the
   * core finishes the command that runs and hands the lighting back.
   */
  protected quit(): void {
    this.lighting.quit().catch((reason: unknown) => this.fail(reason));
  }

  protected dismissError(): void {
    this.error.set(null);
  }

  private async openDevice(id: number): Promise<void> {
    this.device.set(null);
    this.state.set(null);
    this.selectedId.set(id);
    let device: Device;
    try {
      device = await this.lighting.open(id);
    } catch (reason) {
      // Only a device that is not known leaves the open one as it is.
      if (toCommandError(reason).code !== UNKNOWN_DEVICE) {
        this.opened = null;
      }
      // The device that did not open is not the selected one, so that it
      // can be chosen once more.
      this.selectedId.set(this.opened?.id ?? null);
      throw reason;
    }
    // A scan that could not read the name of a device lists it under a
    // general one. From here on it goes by the name it reported, which is
    // the one that lighting and profiles are kept under, until the next
    // scan: also while another device is open. A device that reported no
    // name this time has no profiles, and keeps the name it is listed with.
    if (device.profiles !== null) {
      this.devices.update((entries) =>
        entries.map((entry) => (entry.id === id ? { ...entry, name: device.name } : entry)),
      );
    }
    // What was chosen belongs to the device that was open before. This
    // one starts with what it shows: the core kept what was chosen for it
    // last, and showed it again.
    this.settings.set(new Map());
    this.adopt(device.shown, device);
    this.profiles.set(device.profiles);
    this.opened = { device, id };
    this.device.set(device);
    this.setState(device.state);
    // What was read belongs to the device that was open before.
    this.about.set(null);
    this.aboutFailure.set(null);
  }

  /**
   * Makes the controls show what `device` shows, in place of what was
   * chosen. A control whose wish still waits to be sent stays as the user
   * left it: the device shows that next, or the control goes back to what
   * is shown here if the device refuses.
   */
  private adopt({ effects, keyColors }: ShownLighting, device: Device): void {
    const keys = device.clusters.find((cluster) => cluster.location === 'primary')?.index;
    // A cluster keeps its color and its speed, also where the effect that
    // is shown lacks one of them or where no effect is shown.
    const settings = new Map<number, ClusterSettings>();
    for (const [cluster, chosen] of this.settings()) {
      const waits = this.wishes.has(effectOn(cluster));
      settings.set(cluster, waits ? chosen : { ...chosen, kind: null });
    }
    this.confirmed.clear();
    for (const { cluster, effect } of effects) {
      // Keys with colors have a dark effect below them, which is not a
      // choice of the user.
      if (keyColors.length > 0 && cluster === keys) {
        continue;
      }
      const rest = settings.get(cluster) ?? { color: DEFAULT_COLOR, periodMs: DEFAULT_PERIOD_MS };
      const shown = settingsOf(effect, rest);
      this.confirmed.set(cluster, shown);
      if (!this.wishes.has(effectOn(cluster))) {
        settings.set(cluster, shown);
      }
    }
    this.settings.set(settings);
    this.confirmedKeyColors = new Map(keyColors.map(({ zone, color }) => [zone, color]));
    if (!this.wishes.has(KEYS)) {
      this.keyColors.set(this.confirmedKeyColors);
    }
    this.keysActive.set(keyColors.length > 0);
  }

  private setState(state: DeviceState): void {
    this.state.set(state);
    if (!state.hostInControl || state.suspended) {
      // The device shows its own lighting, so nothing counts as chosen.
      this.clearEffects(null);
      this.keysActive.set(false);
    }
  }

  private keep(cluster: number, chosen: ClusterSettings): void {
    this.settings.set(new Map(this.settings()).set(cluster, chosen));
  }

  /**
   * Forgets the chosen effect of every cluster, except the one given and
   * those whose effect still waits to be sent.
   */
  private clearEffects(except: number | null): void {
    for (const cluster of [...this.confirmed.keys()]) {
      if (cluster !== except) {
        this.confirmed.delete(cluster);
      }
    }
    const cleared = new Map<number, ClusterSettings>();
    for (const [cluster, chosen] of this.settings()) {
      const stays = cluster === except || this.wishes.has(effectOn(cluster));
      cleared.set(cluster, stays ? chosen : { ...chosen, kind: null });
    }
    this.settings.set(cleared);
  }

  /** Forgets the chosen effect of one cluster. */
  private forgetEffect(cluster: number | null): void {
    if (cluster === null) {
      return;
    }
    this.confirmed.delete(cluster);
    const chosen = this.settings().get(cluster);
    if (chosen !== undefined && !this.wishes.has(effectOn(cluster))) {
      this.keep(cluster, { ...chosen, kind: null });
    }
  }

  /**
   * Takes a wish of the user for one control. It is sent at once if the
   * device is free, and after what is being sent if not. The result ends
   * when the wish is sent and the state of the device is read again.
   */
  private ask(control: string, wish: Wish): Promise<void> {
    const waiting = this.wishes.get(control);
    // Asked last, sent last. The wish it replaces was never sent, so the
    // way back is the one from before that wish.
    this.wishes.delete(control);
    this.wishes.set(control, waiting === undefined ? wish : { ...wish, undo: waiting.undo });
    if (!this.busy) {
      this.sending = this.sendAll();
    }
    return this.sending;
  }

  /**
   * Drops the wishes that still wait and were meant for the device that
   * was open until now. A wish to give up what is kept for a device that
   * is not connected stays: it does not depend on which device is open,
   * and the user confirmed it.
   */
  private dropDeviceWishes(): void {
    for (const control of [...this.wishes.keys()]) {
      if (!control.startsWith(FORGET)) {
        this.wishes.delete(control);
      }
    }
  }

  /** Sends the wishes one by one until none is left, and shows their errors. */
  private async sendAll(): Promise<void> {
    this.busy = true;
    this.error.set(null);
    try {
      while (this.wishes.size > 0) {
        const sent: [string, Wish][] = [];
        for (const next of this.nextWish()) {
          sent.push(next);
          await this.sendOne(...next);
        }
        await this.readState();
        for (const [control, wish] of sent) {
          if (!this.wishes.has(control)) {
            wish.settled?.();
          }
        }
        await this.readKnown();
      }
    } finally {
      this.busy = false;
    }
  }

  /** Takes the wishes out of the waiting ones, oldest first, as long as there are any. */
  private *nextWish(): Generator<[string, Wish]> {
    for (;;) {
      const next = this.wishes.entries().next();
      if (next.done === true) {
        return;
      }
      this.wishes.delete(next.value[0]);
      yield next.value;
    }
  }

  private async sendOne(control: string, wish: Wish): Promise<void> {
    this.commands += 1;
    try {
      await wish.send();
    } catch (reason) {
      this.fail(reason);
      const newer = this.wishes.get(control);
      if (newer === undefined) {
        wish.undo?.();
      } else {
        // The newer wish is what the window shows. If it is refused as
        // well, the window goes back to before this one.
        this.wishes.set(control, { ...newer, undo: wish.undo });
      }
    }
  }

  /** Reads the state after sending. Its error does not hide one of a wish. */
  private async readState(): Promise<void> {
    if (this.device() === null) {
      return;
    }
    try {
      this.setState(await this.lighting.state());
    } catch (reason) {
      this.fail(reason, this.error() === null);
    }
  }

  /**
   * Shows why a command failed. If the device is no longer open, because
   * another one answers in its place, its controls go away with it: a
   * scan is the way to a device then.
   */
  private fail(reason: unknown, show = true): void {
    const { code, message } = toCommandError(reason);
    if (show) {
      this.error.set(message);
    }
    // Not if a scan or another device waits to be sent: that one decides.
    if (GONE.has(code) && !this.wishes.has(DEVICE)) {
      this.opened = null;
      this.device.set(null);
      this.state.set(null);
      this.devices.set([]);
      this.selectedId.set(null);
      if (this.phase() === 'ready') {
        this.dropDeviceWishes();
        this.phase.set('empty');
      }
    }
  }
}
