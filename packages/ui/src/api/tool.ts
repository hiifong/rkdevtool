import { getClient } from "@rkdevtool/client";
import type { ActionParams, DownloadExecutePayload } from "@rkdevtool/client";
export const getToolInfo = () => getClient().getToolInfo();
export const listDevices = () => getClient().listDevices();
export const selectDevice = (id: string | null) => getClient().selectDevice(id);
export const partitionList = () => getClient().partitionList();
export const upgradeFirmware = (path: string, noReset = false) =>
  getClient().upgradeFirmware(path, noReset);
export const downloadBoot = (path: string) => getClient().downloadBoot(path);
export const downloadExecute = (payload: DownloadExecutePayload) =>
  getClient().downloadExecute(payload);
export const parseFirmware = (path: string) => getClient().parseFirmware(path);
export const extractFirmware = (path: string, output: string) =>
  getClient().extractFirmware(path, output);
export const readChipInfo = () => getClient().readChipInfo();
export const runAction = (action: string, params?: ActionParams) =>
  getClient().runAction(action, params);
export const getCurrentStorage = () => getClient().getCurrentStorage();
export const isToolBusy = () => getClient().isToolBusy();
