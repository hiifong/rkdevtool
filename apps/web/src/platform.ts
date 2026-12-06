import type { DialogOptions, PlatformServices } from "@rkdevtool/client";
import type { BrowserResources, BrowserFileHandle } from "./resources";
import packageInfo from "../package.json" with { type: "json" };

interface FilePickerWindow {
  showSaveFilePicker?: (options: {
    suggestedName?: string;
    types?: { description: string; accept: Record<string, string[]> }[];
  }) => Promise<BrowserFileHandle>;
}

export function canSaveBrowserFiles(): boolean {
  return (
    typeof window !== "undefined" &&
    typeof (window as unknown as FilePickerWindow).showSaveFilePicker === "function"
  );
}

function unsupported(): never {
  throw Object.assign(new Error("This feature requires the desktop application"), {
    code: "unsupported",
  });
}

function pickFile(
  resources: BrowserResources,
  options?: { allowEmpty?: boolean },
): Promise<ReturnType<BrowserResources["addInput"]> | null> {
  return new Promise((resolve, reject) => {
    const input = document.createElement("input");
    input.type = "file";
    input.hidden = true;
    const finish = (file: File | null) => {
      input.remove();
      if (!file) {
        resolve(null);
        return;
      }
      try {
        resolve(resources.addInput(file, options));
      } catch (error) {
        reject(error);
      }
    };
    input.addEventListener("change", () => finish(input.files?.[0] ?? null), { once: true });
    input.addEventListener("cancel", () => finish(null), { once: true });
    document.body.append(input);
    input.click();
  });
}

export function createBrowserPlatform(
  resources: BrowserResources,
  chooseAgain = () => "choose again",
): PlatformServices {
  return {
    version: async () => packageInfo.version,
    openUrl: async (url) => {
      const parsed = new URL(url);
      if (parsed.protocol !== "https:" && parsed.protocol !== "http:")
        throw new Error("Only HTTP links can be opened");
      window.open(parsed.href, "_blank", "noopener,noreferrer");
    },
    pickFile: (_title, options) => pickFile(resources, options),
    displayPath: (id) => resources.display(id, chooseAgain()),
    open: async (options) => {
      if (options.directory) return unsupported();
      return (await pickFile(resources))?.id ?? null;
    },
    save: async (options) => {
      const picker = (window as unknown as FilePickerWindow).showSaveFilePicker;
      if (!picker) return unsupported();
      try {
        const types = options.filters?.map((filter) => ({
          description: filter.name,
          accept: {
            "application/octet-stream": filter.extensions.map((extension) => `.${extension}`),
          },
        }));
        const handle = await picker.call(window, {
          suggestedName: options.defaultPath?.split(/[/\\]/).pop(),
          types,
        });
        return resources.addOutput(handle);
      } catch (error) {
        if (error instanceof DOMException && error.name === "AbortError") return null;
        throw error;
      }
    },
    message: async (text: string, _options?: DialogOptions) => {
      window.alert(text);
    },
    ask: async (text: string, _options?: DialogOptions) => window.confirm(text),
    join: async () => unsupported(),
    checkUpdate: async () => null,
    installUpdate: async () => unsupported(),
    closeUpdate: async () => {},
    relaunch: async () => unsupported(),
  };
}
