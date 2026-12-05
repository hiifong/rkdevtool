import * as toolApi from "../api/tool";
import { useAppState, type AppState } from "./useAppState";

function extractError(err: unknown): string {
  if (typeof err === "string") return err;
  if (err instanceof Error) return err.message;
  if (err && typeof err === "object" && "message" in err) return String(err.message);
  return String(err);
}

/** A completed RAM transfer can need permission without being a failed write. */
export function commandErrorLog(err: unknown): [string, "info" | "error"] {
  if (err && typeof err === "object" && "code" in err && err.code === "reconnect_required") {
    return [extractError(err), "info"];
  }
  return [String(err), "error"];
}

export function createToolCommand({ busy, setBusy }: Pick<AppState, "busy" | "setBusy">) {
  async function run<T>(task: () => Promise<T>, label?: string): Promise<T> {
    if (busy.value) throw new Error("Another task is already running; please wait");
    setBusy(true);
    try {
      return await task();
    } catch (err) {
      const wrapped = Object.assign(
        new Error(label ? `${label}: ${extractError(err)}` : extractError(err)),
        { cause: err },
      );
      if (err && typeof err === "object" && "code" in err)
        Object.assign(wrapped, { code: err.code });
      throw wrapped;
    } finally {
      setBusy(false);
    }
  }

  return { busy, run };
}

export function useToolCommand() {
  return createToolCommand(useAppState());
}

export { toolApi };
