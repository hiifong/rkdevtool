import { getPlatform } from "@rkdevtool/client";

function sanitizeFirmwareName(path: string): string {
  const base = path.split(/[/\\]/).pop() ?? "firmware";
  const withoutExt = base.includes(".") ? base.replace(/\.[^.]+$/, "") : base;
  return withoutExt.replace(/[<>:"/\\|?*\x00-\x1f]/g, "_").trim() || "firmware";
}

function formatExtractTimestamp(date = new Date()): string {
  const pad = (value: number) => String(value).padStart(2, "0");
  return `${date.getFullYear()}${pad(date.getMonth() + 1)}${pad(date.getDate())}-${pad(date.getHours())}${pad(date.getMinutes())}${pad(date.getSeconds())}`;
}

export function buildExtractDirName(firmwarePath: string): string {
  return `rkdevtool_${sanitizeFirmwareName(firmwarePath)}_${formatExtractTimestamp()}`;
}

export function buildSerialLogFileName(date = new Date()): string {
  return `rkdevtool_serial_${formatExtractTimestamp(date)}.log`;
}

export async function buildExtractOutputDir(
  parentDir: string,
  firmwarePath: string,
): Promise<string> {
  return getPlatform().join(parentDir, buildExtractDirName(firmwarePath));
}

export async function buildSerialLogPath(parentDir: string): Promise<string> {
  return getPlatform().join(parentDir, buildSerialLogFileName());
}

export function buildExportImageFileName(date = new Date()): string {
  return `rkdevtool_dump_${formatExtractTimestamp(date)}.img`;
}
