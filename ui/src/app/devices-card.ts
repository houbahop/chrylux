// SPDX-License-Identifier: GPL-3.0-or-later

import { ChangeDetectionStrategy, Component, computed, input, output, signal } from '@angular/core';

/** One line of the list of devices. */
export interface DeviceRow {
  /** Tells the lines apart, also two devices that report the same name. */
  readonly key: string;
  readonly name: string;
  /** Names a connected device for opening it. `null` if it is not connected. */
  readonly id: number | null;
  /** Whether lighting is kept to be shown again on the device. */
  readonly hasLighting: boolean;
  /** How many profiles the device has. */
  readonly profiles: number;
}

/**
 * The devices the application knows: the connected ones, of which one is
 * open, and the ones that are not connected and have lighting or profiles
 * kept for them. What is kept for one of the latter can be removed, after
 * a second click that confirms it.
 */
@Component({
  selector: 'app-devices-card',
  templateUrl: './devices-card.html',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class DevicesCard {
  readonly rows = input.required<readonly DeviceRow[]>();
  /** The ID of the device that is open or being opened. */
  readonly selectedId = input.required<number | null>();
  /** Whether nothing can be chosen at the moment. */
  readonly disabled = input(false);

  /** The ID of a connected device that the user wants to open. */
  readonly selected = output<number>();
  /** The name of a device that the user wants to have removed, confirmed. */
  readonly removed = output<string>();

  /** The line whose removal waits for the second click. */
  private readonly asked = signal<string | null>(null);

  /** That line, for as long as it is in the list and not connected. */
  protected readonly confirming = computed(() => {
    const asked = this.asked();
    return this.rows().some((row) => row.id === null && row.key === asked) ? asked : null;
  });

  /** Whether the list has a device that is not connected, which the note below it is about. */
  protected readonly someNotConnected = computed(() => this.rows().some((row) => row.id === null));

  /** What is kept for a device, such as `saved lighting and 2 profiles`. */
  protected keptText({ hasLighting, profiles }: DeviceRow): string {
    const parts = [
      ...(hasLighting ? ['saved lighting'] : []),
      ...(profiles > 0 ? [profiles === 1 ? '1 profile' : `${profiles} profiles`] : []),
    ];
    return parts.join(' and ');
  }

  protected askToRemove(row: DeviceRow): void {
    this.asked.set(row.key);
  }

  protected keep(): void {
    this.asked.set(null);
  }

  protected remove(row: DeviceRow): void {
    this.asked.set(null);
    this.removed.emit(row.name);
  }
}
