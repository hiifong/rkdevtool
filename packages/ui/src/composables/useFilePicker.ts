import { getPlatform } from "@rkdevtool/client";
export async function pickFile(title?: string): Promise<string | null> {
  return (await getPlatform().pickFile(title))?.id ?? null;
}
