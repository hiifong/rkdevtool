import type { InputRef } from "@rkdevtool/client";

export interface BrowserWritable {
  write(bytes: Uint8Array): Promise<void>;
  close(): Promise<void>;
  abort(reason?: unknown): Promise<void>;
}

export interface BrowserFileHandle {
  readonly name: string;
  createWritable(): Promise<BrowserWritable>;
}

function resourceId(kind: string, name: string): string {
  return `browser-${kind}:${crypto.randomUUID()}:${encodeURIComponent(name)}`;
}

/** IDs can be saved in a form; access is granted only by a live browser handle. */
export class BrowserResources {
  private readonly inputs = new Map<string, File>();
  private readonly outputs = new Map<string, BrowserFileHandle>();

  addInput(file: File, options: { allowEmpty?: boolean } = {}): InputRef {
    if (
      !Number.isSafeInteger(file.size) ||
      file.size < 0 ||
      (!options.allowEmpty && file.size === 0)
    )
      throw new Error("Choose a nonempty file smaller than the browser's exact integer limit");
    const id = resourceId("file", file.name);
    this.inputs.set(id, file);
    return { id, name: file.name, size: file.size };
  }

  input(id: string): File {
    const file = this.inputs.get(id);
    if (!file)
      throw Object.assign(
        new Error(
          `Choose ${this.name(id) || "the firmware file"} again; saved filenames do not restore browser file access`,
        ),
        { code: "file_selection_required" },
      );
    return file;
  }

  addOutput(handle: BrowserFileHandle): string {
    const id = resourceId("output", handle.name);
    this.outputs.set(id, handle);
    return id;
  }

  output(id: string): BrowserFileHandle {
    const handle = this.outputs.get(id);
    if (!handle)
      throw Object.assign(new Error("Choose an output file again before exporting"), {
        code: "file_selection_required",
      });
    return handle;
  }

  display(id: string, chooseAgain = "choose again"): string {
    if (!id) return "";
    const name = this.name(id);
    return this.inputs.has(id) || this.outputs.has(id) ? name : `${name} — ${chooseAgain}`;
  }

  private name(id: string): string {
    if (id.startsWith("browser-file:") || id.startsWith("browser-output:")) {
      try {
        return decodeURIComponent(id.slice(id.lastIndexOf(":") + 1));
      } catch {
        return "File";
      }
    }
    return id.split(/[/\\]/).pop() || "File";
  }
}
