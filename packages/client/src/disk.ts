/** Whole host disks are distinct from RockUSB devices and ADB targets. */
import type { DiskEvent, PhysicalDisk, PreparedDisk } from "./generated";
export type { DiskEvent, PhysicalDisk, PreparedDisk } from "./generated";
export interface DiskClient {
  list(): Promise<PhysicalDisk[]>;
  prepare(
    path: string,
    diskId: string,
    onProgress: (event: DiskEvent) => void,
  ): Promise<PreparedDisk>;
  flash(
    planId: string,
    confirmation: string,
    onProgress: (event: DiskEvent) => void,
  ): Promise<void>;
  cancel(): Promise<void>;
}
