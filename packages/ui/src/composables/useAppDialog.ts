import { inject, onUnmounted, provide, readonly, shallowRef, type InjectionKey } from "vue";

export interface AppMessageOptions {
  title: string;
  highlight?: string;
  confirmLabel?: string;
}

export interface AppMessage extends AppMessageOptions {
  text: string;
}

interface PendingMessage {
  message: AppMessage;
  resolve: () => void;
}

export function createAppDialog() {
  const currentMessage = shallowRef<AppMessage | null>(null);
  const queue: PendingMessage[] = [];
  let active: PendingMessage | undefined;
  let disposed = false;

  function message(text: string, options: AppMessageOptions): Promise<void> {
    if (disposed) return Promise.resolve();
    return new Promise((resolve) => {
      const pending = { message: { ...options, text }, resolve };
      if (active) queue.push(pending);
      else {
        active = pending;
        currentMessage.value = pending.message;
      }
    });
  }

  function close() {
    if (!active) return;
    active.resolve();
    active = queue.shift();
    currentMessage.value = active?.message ?? null;
  }

  function dispose() {
    disposed = true;
    active?.resolve();
    for (const pending of queue.splice(0)) pending.resolve();
    active = undefined;
    currentMessage.value = null;
  }

  return { currentMessage: readonly(currentMessage), message, close, dispose };
}

const APP_DIALOG_KEY: InjectionKey<ReturnType<typeof createAppDialog>> = Symbol("app-dialog");

export function provideAppDialog() {
  const dialog = createAppDialog();
  provide(APP_DIALOG_KEY, dialog);
  onUnmounted(dialog.dispose);
  return dialog;
}

export function useAppDialog() {
  const dialog = inject(APP_DIALOG_KEY);
  if (!dialog) throw new Error("useAppDialog must be used within AppShell");
  return dialog;
}
