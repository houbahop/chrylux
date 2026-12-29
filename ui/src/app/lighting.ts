// SPDX-License-Identifier: GPL-3.0-or-later

import { Injectable } from '@angular/core';
import { invoke } from '@tauri-apps/api/core';

/** The effects the application can show. */
export type EffectKind = 'off' | 'static' | 'breathe' | 'cycle';

/** One device with lighting that a scan found. */
export interface DeviceEntry {
  /** Names the device for `open`. It means nothing outside the application. */
  readonly id: number;
  readonly name: string;
}

/** One device that lighting or profiles are kept for, connected or not. */
export interface KnownDevice {
  /** The name the device reports. What is kept goes by it. */
  readonly name: string;
  /** Whether lighting is kept to be shown again on the device. */
  readonly hasLighting: boolean;
  /** How many profiles the device has. */
  readonly profiles: number;
}

/** The brightness values a device accepts. */
export interface BrightnessRange {
  readonly min: number;
  readonly max: number;
  /** The values the device tells apart, lowest first. Empty if unknown. */
  readonly levels: readonly number[];
}

/** One group of lights of a device. */
export interface Cluster {
  readonly index: number;
  readonly location: 'primary' | 'logo' | 'other';
  readonly effects: readonly EffectKind[];
}

/** What changes while a device is open. */
export interface DeviceState {
  readonly hostInControl: boolean;
  /**
   * Whether the device shows its own lighting all the same, as a keyboard
   * does when no key was pressed for some time.
   */
  readonly suspended: boolean;
  readonly brightness: number | null;
  /**
   * The name of the profile that the device shows, if it shows one:
   * showing that profile would change nothing.
   */
  readonly activeProfile: string | null;
  /**
   * The name of the profile that was shown or saved last, if the device
   * shows other lighting by now and no profile at all.
   */
  readonly changedProfile: string | null;
}

/** An open device: what it can do, the state it is in and what it shows. */
export interface Device {
  readonly name: string;
  readonly brightness: BrightnessRange | null;
  readonly clusters: readonly Cluster[];
  /** The zones whose color can be set one by one. Empty if there are none. */
  readonly keyZones: readonly number[];
  readonly minPeriodMs: number;
  readonly maxPeriodMs: number;
  readonly state: DeviceState;
  /**
   * What the device shows of the application. The core keeps what was
   * chosen for a device and shows it again when the device is opened.
   */
  readonly shown: ShownLighting;
  /**
   * The names of the profiles of the device, in their order. `null` for a
   * device that reports no name: the core keeps nothing for it.
   */
  readonly profiles: readonly string[] | null;
}

/** What a device reports about its battery. */
export interface Battery {
  readonly millivolts: number;
  /**
   * How full the battery is, in percent: an estimate that the core works
   * out from the voltage. `null` on power from outside, unless it is full.
   */
  readonly percent: number | null;
  /** Where the device takes its power from. All but `battery` mean power from outside. */
  readonly supply: 'battery' | 'charging' | 'full' | 'notCharging' | 'unknown';
}

/** One part of a device and its version. */
export interface FirmwarePart {
  readonly kind: 'application' | 'bootloader' | 'hardware' | 'other';
  /** The name, the version and the build, such as `MPK 09.04, build 0042`. */
  readonly version: string;
  /** Whether this is the firmware the device runs. */
  readonly active: boolean;
}

/** What a device reports about its battery and its firmware. */
export interface DeviceAbout {
  /** `null` for a device that reports no battery. */
  readonly battery: Battery | null;
  readonly firmware: readonly FirmwarePart[];
}

/** An effect with its settings, as the application core expects it. */
export type Effect =
  | { readonly kind: 'off' }
  | { readonly kind: 'static'; readonly color: string }
  | { readonly kind: 'breathe'; readonly color: string; readonly periodMs: number }
  | { readonly kind: 'cycle'; readonly periodMs: number };

/** The color of one zone, as the application core expects it. */
export interface KeyColor {
  readonly zone: number;
  /** As `#rrggbb`. */
  readonly color: string;
}

/** The lighting a device shows for the application. */
export interface ShownLighting {
  /** The effect of each cluster that has one. */
  readonly effects: readonly { readonly cluster: number; readonly effect: Effect }[];
  /**
   * The colors of single keys. With colors, the cluster of the keys has a
   * dark effect below them.
   */
  readonly keyColors: readonly KeyColor[];
}

/** What came of showing a profile. */
export interface ProfileShown {
  /**
   * What the device shows for the application afterwards. After a failure
   * that is as much of the profile as the device confirmed.
   */
  readonly shown: ShownLighting;
  /** Why the device does not show all of the profile, if it does not. */
  readonly failure: CommandError | null;
}

/** What showing an effect did besides the effect itself. */
export interface EffectShown {
  /**
   * Whether the application took control of the lighting for this effect.
   * Effects shown before are gone then, on every cluster.
   */
  tookControl: boolean;
}

/** Why a command failed. */
export interface CommandError {
  readonly code: string;
  readonly message: string;
}

/** Turns whatever a command was rejected with into a `CommandError`. */
export function toCommandError(reason: unknown): CommandError {
  if (typeof reason === 'object' && reason !== null && 'message' in reason) {
    const { code, message } = reason as { code?: unknown; message: unknown };
    return { code: typeof code === 'string' ? code : 'unknown', message: String(message) };
  }
  return { code: 'rejected', message: String(reason) };
}

/**
 * The fifteen commands of the application core: eleven for the lighting,
 * two for what is kept for each device, one that reads the battery and
 * the firmware of a device and one that ends the application.
 *
 * This is everything the user interface can ask for. Each call is checked
 * again in the core, which never takes bytes or device paths from here.
 */
@Injectable({ providedIn: 'root' })
export class Lighting {
  /** Looks for connected devices with lighting. Closes the open device. */
  scan(): Promise<DeviceEntry[]> {
    return invoke<DeviceEntry[]>('scan_devices');
  }

  /**
   * Whether the devices should be scanned again, because the connection of
   * a device changed since the last scan. Nothing is sent to a device.
   */
  scanIsDue(): Promise<boolean> {
    return invoke<boolean>('scan_is_due');
  }

  /** The devices that lighting or profiles are kept for. */
  knownDevices(): Promise<KnownDevice[]> {
    return invoke<KnownDevice[]>('known_devices');
  }

  /**
   * Gives up the lighting and the profiles that are kept for a device
   * which the last scan did not find. Returns the devices that something
   * is kept for then.
   */
  forgetDevice(name: string): Promise<KnownDevice[]> {
    return invoke<KnownDevice[]>('forget_device', { name });
  }

  /** Opens a device of the last scan. It shows what was chosen for it last. */
  open(id: number): Promise<Device> {
    return invoke<Device>('open_device', { id });
  }

  /** Reads the state of the open device. */
  state(): Promise<DeviceState> {
    return invoke<DeviceState>('device_state');
  }

  /** Reads what the open device reports about its battery and its firmware. */
  about(): Promise<DeviceAbout> {
    return invoke<DeviceAbout>('device_about');
  }

  /** Sets the brightness of the open device. */
  setBrightness(value: number): Promise<void> {
    return invoke<void>('set_brightness', { value });
  }

  /** Shows an effect on one cluster of the open device. */
  showEffect(cluster: number, effect: Effect): Promise<EffectShown> {
    return invoke<EffectShown>('show_effect', { cluster, effect });
  }

  /** Shows a color on each of the given zones of the open device. */
  showKeyColors(keys: readonly KeyColor[]): Promise<EffectShown> {
    return invoke<EffectShown>('show_key_colors', { keys });
  }

  /** Hands the lighting of the open device back to the device. */
  handBack(): Promise<void> {
    return invoke<void>('hand_back');
  }

  /**
   * Keeps what the open device shows as a profile with this name, in place
   * of a profile of that name. Returns the names of its profiles.
   */
  saveProfile(name: string): Promise<string[]> {
    return invoke<string[]>('save_profile', { name });
  }

  /**
   * Shows a profile of the open device. Returns what the device shows
   * then, also if it could not show all of the profile.
   */
  showProfile(name: string): Promise<ProfileShown> {
    return invoke<ProfileShown>('show_profile', { name });
  }

  /** Gives up a profile of the open device. Returns the names of its profiles. */
  deleteProfile(name: string): Promise<string[]> {
    return invoke<string[]>('delete_profile', { name });
  }

  /** Ends the application. The lighting goes back to the device. */
  quit(): Promise<void> {
    return invoke<void>('quit');
  }
}
