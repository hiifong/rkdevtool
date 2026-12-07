/** Browser USB IO only. Protocol commands and firmware decisions live in Rust. */
export interface UsbEndpoint {
  endpointNumber: number;
  direction: "in" | "out";
  type: string;
  packetSize?: number;
}
export interface UsbAlternate {
  alternateSetting: number;
  interfaceClass: number;
  interfaceSubclass?: number;
  interfaceProtocol?: number;
  endpoints: UsbEndpoint[];
}
export interface UsbInterface {
  interfaceNumber: number;
  alternate: UsbAlternate;
  alternates: UsbAlternate[];
}
export interface UsbConfiguration {
  configurationValue: number;
  interfaces: UsbInterface[];
}
export interface UsbDevice {
  vendorId: number;
  productId: number;
  serialNumber?: string;
  productName?: string;
  deviceVersionSubminor?: number;
  usbVersionSubminor?: number;
  opened: boolean;
  configuration: UsbConfiguration | null;
  configurations: UsbConfiguration[];
  open(): Promise<void>;
  close(): Promise<void>;
  selectConfiguration(value: number): Promise<void>;
  claimInterface(number: number): Promise<void>;
  releaseInterface(number: number): Promise<void>;
  selectAlternateInterface(number: number, alternate: number): Promise<void>;
  transferOut(
    endpoint: number,
    data: Uint8Array,
  ): Promise<{ status: string; bytesWritten: number }>;
  transferIn(endpoint: number, length: number): Promise<{ status: string; data?: DataView }>;
  controlTransferOut(
    setup: {
      requestType: string;
      recipient: string;
      request: number;
      value: number;
      index: number;
    },
    data: Uint8Array,
  ): Promise<{ status: string; bytesWritten: number }>;
}
export interface UsbManager {
  getDevices(): Promise<UsbDevice[]>;
  requestDevice(options: { filters: { vendorId: number }[] }): Promise<UsbDevice>;
  addEventListener(
    event: "connect" | "disconnect",
    callback: (event: { device: UsbDevice }) => void,
  ): void;
  removeEventListener(
    event: "connect" | "disconnect",
    callback: (event: { device: UsbDevice }) => void,
  ): void;
}

export function availableUsb(): UsbManager {
  if (!globalThis.isSecureContext) throw new Error("WebUSB requires HTTPS or localhost");
  const usb = (globalThis.navigator as Navigator & { usb?: UsbManager }).usb;
  if (!usb)
    throw new Error("This browser does not support WebUSB. Open RKDevTool in Chrome or Edge");
  return usb;
}

/** Call directly inside the Connect button's user gesture. */
export async function requestRockchipDevice(usb: UsbManager = availableUsb()): Promise<UsbDevice> {
  const device = await usb.requestDevice({ filters: [{ vendorId: 0x2207 }] });
  if (device.vendorId !== 0x2207)
    throw new Error("The selected device is not a Rockchip USB device");
  if (!isRockusbDevice(device))
    throw new Error("The selected device has no compatible RockUSB interface");
  return device;
}

function rockusbAlternate(alternate: UsbAlternate): boolean {
  if (alternate.interfaceClass !== 0xff) return false;
  // Android's ADB and fastboot protocols also use vendor-class bulk endpoints.
  return !(
    alternate.interfaceSubclass === 0x42 &&
    (alternate.interfaceProtocol === 0x01 || alternate.interfaceProtocol === 0x03)
  );
}

function bulkPair(alternate: UsbAlternate): boolean {
  return (
    alternate.endpoints.filter(
      (endpoint) => endpoint.type === "bulk" && endpoint.direction === "in",
    ).length === 1 &&
    alternate.endpoints.filter(
      (endpoint) => endpoint.type === "bulk" && endpoint.direction === "out",
    ).length === 1
  );
}

function rockusbConfiguration(configuration: UsbConfiguration): boolean {
  return configuration.interfaces.some((iface) =>
    iface.alternates.some(
      (alternate) =>
        rockusbAlternate(alternate) &&
        (bulkPair(alternate) || (iface.interfaceNumber === 0 && alternate.endpoints.length === 0)),
    ),
  );
}

/** Identify usable RockUSB descriptors before opening or matching a USB device. */
export function isRockusbDevice(device: UsbDevice): boolean {
  if (device.vendorId !== 0x2207 || device.productId >> 8 === 0) return false;
  const configurations = device.configuration ? [device.configuration] : device.configurations;
  return (configurations ?? []).some(rockusbConfiguration);
}

/** The common usbplug serial identifies its vendor, not a physical board. */
export function deviceSerial(device: UsbDevice): string | undefined {
  const serial = device.serialNumber?.trim();
  return serial && serial.toLowerCase() !== "rockchip" ? serial : undefined;
}

/** A bulk query is available only on a vendor interface, never inferred by name. */
export function hasRockusbBulkInterface(device: UsbDevice): boolean {
  const configurations = device.configuration ? [device.configuration] : device.configurations;
  return (configurations ?? []).some((configuration) =>
    configuration.interfaces.some((iface) =>
      iface.alternates.some((alternate) => rockusbAlternate(alternate) && bulkPair(alternate)),
    ),
  );
}

type InterfaceChoice = {
  number: number;
  alternate: UsbAlternate;
  input?: number;
  inputPacketSize?: number;
  output?: number;
};
function interfaceChoice(device: UsbDevice): InterfaceChoice {
  const configuration = device.configuration;
  if (!configuration) throw new Error("The USB device has no selected configuration");
  const choices: InterfaceChoice[] = [];
  for (const iface of configuration.interfaces) {
    for (const alternate of iface.alternates) {
      if (!rockusbAlternate(alternate)) continue;
      const inputs = alternate.endpoints.filter(
        (endpoint) => endpoint.type === "bulk" && endpoint.direction === "in",
      );
      const outputs = alternate.endpoints.filter(
        (endpoint) => endpoint.type === "bulk" && endpoint.direction === "out",
      );
      if (inputs.length === 1 && outputs.length === 1)
        choices.push({
          number: iface.interfaceNumber,
          alternate,
          input: inputs[0]!.endpointNumber,
          inputPacketSize: inputs[0]!.packetSize,
          output: outputs[0]!.endpointNumber,
        });
    }
  }
  const zero = choices.filter((choice) => choice.number === 0);
  if (zero.length === 1) return zero[0]!;
  if (choices.length === 1) return choices[0]!;
  if (choices.length > 1)
    throw new Error("Multiple USB interfaces could be RockUSB; the target interface is ambiguous");
  // Maskrom may expose control transfers only. Bulk operations remain unavailable
  // until the selected board's RAM Loader interface is ready.
  const control = configuration.interfaces.flatMap((iface) =>
    iface.interfaceNumber === 0
      ? iface.alternates.filter(
          (alternate) => rockusbAlternate(alternate) && alternate.endpoints.length === 0,
        )
      : [],
  );
  if (control.length === 1) return { number: 0, alternate: control[0]! };
  throw new Error("No compatible RockUSB interface was found");
}

function exactWrite(result: { status: string; bytesWritten: number }, expected: number) {
  if (result.status !== "ok") throw new Error(`USB write failed: ${result.status}`);
  if (result.bytesWritten !== expected)
    throw new Error(`Short USB write: ${result.bytesWritten}/${expected} bytes`);
}

// A timed-out WebUSB transfer cannot be cancelled directly. Keep its close
// shared across bridges so a new operation cannot race an unfinished close.
const closingDevices = new WeakMap<UsbDevice, Promise<void>>();
const openingDevices = new WeakSet<UsbDevice>();
function closeDevice(device: UsbDevice, force = false): Promise<void> {
  const pending = closingDevices.get(device);
  if (pending) return pending;
  if (!device.opened && !force) return Promise.resolve();
  let closing: Promise<void>;
  try {
    closing = device.close();
  } catch (error) {
    closing = Promise.reject(error);
  }
  const confirmed = closing.then(() => {
    if (device.opened)
      throw new Error("USB close could not be confirmed; reconnect the selected board");
    closingDevices.delete(device);
  });
  closingDevices.set(device, confirmed);
  // Retain failed or pending entries to quarantine the old USBDevice. A real
  // disconnect/reselection gives the browser a fresh object when needed.
  void confirmed.catch(() => {});
  return confirmed;
}

async function within<T>(promise: Promise<T>, milliseconds: number, message: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      promise,
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject(new Error(message)), milliseconds);
      }),
    ]);
  } finally {
    if (timer !== undefined) clearTimeout(timer);
  }
}

export class BrowserUsbBridge {
  private current: UsbDevice;
  private claimed: number | undefined;
  private input: number | undefined;
  private inputPacketSize = 1;
  private output: number | undefined;
  private connected = true;
  private timeout = 30_000;
  private readonly onDisconnect = (event: { device: UsbDevice }) => {
    if (event.device === this.current) this.connected = false;
  };
  private disposed = false;
  private invalidated = false;
  private reconnectDeadline: number | undefined;
  private readonly reconnectTimeout: number;
  private readonly authorizationTimeout: number;
  private readonly cleanupTimeout: number;
  private readonly pollInterval: number;
  constructor(
    private readonly usb: UsbManager,
    device: UsbDevice,
    timing: {
      transferTimeout?: number;
      reconnectTimeout?: number;
      authorizationTimeout?: number;
      cleanupTimeout?: number;
      pollInterval?: number;
    } = {},
  ) {
    if (device.vendorId !== 0x2207) throw new Error("A Rockchip USB device is required");
    if (!isRockusbDevice(device)) throw new Error("No compatible RockUSB interface was found");
    this.current = device;
    this.timeout = timing.transferTimeout ?? 30_000;
    this.reconnectTimeout = timing.reconnectTimeout ?? 30_000;
    this.authorizationTimeout = timing.authorizationTimeout ?? 1_000;
    this.cleanupTimeout = timing.cleanupTimeout ?? 5_000;
    this.pollInterval = timing.pollInterval ?? 250;
    for (const value of [
      this.timeout,
      this.reconnectTimeout,
      this.authorizationTimeout,
      this.cleanupTimeout,
      this.pollInterval,
    ]) {
      if (!Number.isFinite(value) || value <= 0 || value > 30_000)
        throw new Error("Invalid USB timeout");
    }
    usb.addEventListener("disconnect", this.onDisconnect);
  }
  get device() {
    return this.current;
  }
  isConnected() {
    return this.connected;
  }
  async isMaskrom(): Promise<boolean> {
    return ((this.current.usbVersionSubminor ?? 0) & 1) === 0;
  }

  async open() {
    if (this.disposed || this.invalidated)
      throw new Error("USB session is closed; reconnect the selected board");
    if (!isRockusbDevice(this.current))
      throw new Error("No compatible RockUSB interface was found");
    if (openingDevices.has(this.current) || closingDevices.has(this.current))
      throw new Error(
        "USB open or close is pending or could not be confirmed; reconnect the selected board",
      );
    if (!this.current.opened) {
      const device = this.current;
      openingDevices.add(device);
      const opening = (async () => {
        await device.open();
        // Some browsers may finish opening after our timeout/cleanup. Keep the
        // object reserved until that open settles, then close the late handle.
        if (this.invalidated || this.disposed) await closeDevice(device, true);
      })().finally(() => openingDevices.delete(device));
      await this.withTimeout(opening);
    }
    try {
      if (!this.current.configuration) {
        const configurations = this.current.configurations.filter(rockusbConfiguration);
        const config =
          configurations.find((value) => value.configurationValue === 1) ??
          (configurations.length === 1 ? configurations[0] : undefined);
        if (!config) throw new Error("The USB configuration is ambiguous or unavailable");
        await this.withTimeout(this.current.selectConfiguration(config.configurationValue));
      }
      const choice = interfaceChoice(this.current);
      if (this.claimed === undefined) {
        await this.withTimeout(this.current.claimInterface(choice.number));
        this.claimed = choice.number;
      }
      if (
        this.current.configuration?.interfaces.find(
          (iface) => iface.interfaceNumber === choice.number,
        )?.alternate.alternateSetting !== choice.alternate.alternateSetting
      ) {
        await this.withTimeout(
          this.current.selectAlternateInterface(choice.number, choice.alternate.alternateSetting),
        );
      }
      this.input = choice.input;
      const packetSize = choice.inputPacketSize ?? 1;
      if (!Number.isInteger(packetSize) || packetSize < 1 || packetSize > 1024)
        throw new Error("Invalid USB endpoint packet size");
      this.inputPacketSize = packetSize;
      this.output = choice.output;
      this.connected = true;
    } catch (error) {
      this.connected = false;
      await this.release().catch(() => {});
      throw error;
    }
  }
  private ready() {
    if (this.invalidated || !this.connected || !this.current.opened || this.claimed === undefined)
      throw new Error("The selected USB device is disconnected or is not open");
  }
  async writeControl(
    requestType: number,
    request: number,
    value: number,
    index: number,
    data: Uint8Array,
  ) {
    this.ready();
    if ((requestType & 0x80) !== 0) throw new Error("An outbound USB control request is required");
    const type = ["standard", "class", "vendor"][(requestType >> 5) & 3];
    const recipient = ["device", "interface", "endpoint", "other"][requestType & 0x1f];
    if (!type || !recipient) throw new Error("Invalid USB control request type");
    exactWrite(
      await this.withTimeout(
        this.current.controlTransferOut(
          { requestType: type, recipient, request, value, index },
          data,
        ),
      ),
      data.byteLength,
    );
  }
  async writeBulk(data: Uint8Array) {
    this.ready();
    if (this.output === undefined)
      throw new Error("RAM Loader is required before RockUSB bulk writes");
    exactWrite(
      await this.withTimeout(this.current.transferOut(this.output, data)),
      data.byteLength,
    );
  }
  async readBulk(length: number): Promise<Uint8Array> {
    this.ready();
    if (this.input === undefined)
      throw new Error("RAM Loader is required before RockUSB bulk reads");
    if (!Number.isSafeInteger(length) || length < 0 || length > 32 * 1024 * 1024)
      throw new Error("Invalid USB transfer length");
    // Match the native USB adapter: the host buffer spans whole packets even
    // for small replies such as the 13-byte RockUSB status wrapper.
    const transferLength = Math.ceil(length / this.inputPacketSize) * this.inputPacketSize;
    const result = await this.withTimeout(this.current.transferIn(this.input, transferLength));
    if (result.status !== "ok") throw new Error(`USB read failed: ${result.status}`);
    if (!result.data || result.data.byteLength < length)
      throw new Error(`Short USB read: ${result.data?.byteLength ?? 0}/${length} bytes`);
    // Copy only this transfer, never a whole firmware or backing buffer slice.
    return new Uint8Array(result.data.buffer, result.data.byteOffset, length).slice();
  }
  private async withTimeout<T>(transfer: Promise<T>): Promise<T> {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const device = this.current;
    const budget =
      this.reconnectDeadline === undefined
        ? this.timeout
        : Math.max(1, Math.min(this.timeout, this.reconnectDeadline - Date.now()));
    try {
      return await Promise.race([
        transfer,
        new Promise<never>((_, reject) => {
          timer = setTimeout(() => {
            this.connected = false;
            this.invalidated = true;
            // Closing invalidates the outstanding transfer; it must not be retried
            // on a different device or left running alongside a later command.
            void closeDevice(device, true).catch(() => {});
            this.claimed = undefined;
            reject(
              new Error(
                "The USB transfer timed out; reconnect the selected board before continuing",
              ),
            );
          }, budget);
        }),
      ]);
    } finally {
      if (timer !== undefined) clearTimeout(timer);
    }
  }
  async sleep(milliseconds: number) {
    if (!Number.isFinite(milliseconds) || milliseconds < 0 || milliseconds > 30_000)
      throw new Error("Invalid USB wait duration");
    await new Promise((resolve) => setTimeout(resolve, milliseconds));
  }
  async reconnect() {
    this.reconnectDeadline = Date.now() + this.reconnectTimeout;
    try {
      await this.reconnectWithinBudget();
    } finally {
      this.reconnectDeadline = undefined;
    }
  }
  /** USB3 changes the serial to a one-use marker; no original-device fallback is safe. */
  async switchUsb3Reconnect(tag: string): Promise<boolean> {
    if (!/^[0-9a-f]{8}$/i.test(tag)) throw new Error("Invalid USB3 reconnect marker");
    const original = this.current;
    await this.release();
    this.connected = false;
    this.reconnectDeadline = Date.now() + this.authorizationTimeout;
    try {
      while (Date.now() < this.reconnectDeadline) {
        const matches = (await this.withTimeout(this.usb.getDevices())).filter(
          (device) =>
            isRockusbDevice(device) &&
            device.vendorId === original.vendorId &&
            device.productId === original.productId &&
            ((device.usbVersionSubminor ?? 0) & 1) === ((original.usbVersionSubminor ?? 0) & 1) &&
            deviceSerial(device) === tag,
        );
        if (matches.length > 1)
          throw Object.assign(new Error("USB3 reconnect marker matches multiple devices"), {
            code: "reconnect_required",
          });
        if (matches.length === 1) {
          this.current = matches[0]!;
          this.connected = true;
          await this.open();
          return true;
        }
        await this.sleep(
          Math.max(1, Math.min(this.pollInterval, this.reconnectDeadline - Date.now())),
        );
      }
      return false;
    } finally {
      this.reconnectDeadline = undefined;
    }
  }
  private async reconnectWithinBudget() {
    const original = this.current;
    const serial = deviceSerial(original);
    await this.release();
    this.connected = false;
    const deadline = this.reconnectDeadline!;
    // A brief enumeration gap can preserve the same authorized USB object.
    // Beyond that, an unidentifiable new object needs a user gesture to grant
    // access. Waiting the full Loader deadline cannot grant that permission.
    const authorizationDeadline = Math.min(deadline, Date.now() + this.authorizationTimeout);
    let lastError: unknown;
    while (Date.now() < deadline) {
      const devices = (await this.withTimeout(this.usb.getDevices())).filter(isRockusbDevice);
      let target = devices.find((device) => device === original);
      if (!target && serial) {
        const matches = devices.filter((device) => deviceSerial(device) === serial);
        if (matches.length > 1)
          throw Object.assign(
            new Error(
              "More than one device has the selected serial number; explicitly reconnect the target board",
            ),
            { code: "reconnect_required" },
          );
        target = matches.length === 1 ? matches[0] : undefined;
      }
      if (target && hasRockusbBulkInterface(target)) {
        this.current = target;
        this.connected = true;
        try {
          await this.open();
          return;
        } catch (error) {
          if (this.invalidated) throw error;
          lastError = error;
        }
      } else if (
        !serial &&
        (devices.some((device) => device !== original) || Date.now() >= authorizationDeadline)
      ) {
        throw Object.assign(
          new Error(
            "Loader changed the USB identity. Click Connect and explicitly select the same board before continuing",
          ),
          { code: "reconnect_required" },
        );
      }
      await this.sleep(
        Math.max(
          1,
          Math.min(
            this.pollInterval,
            deadline - Date.now(),
            serial ? Infinity : authorizationDeadline - Date.now(),
          ),
        ),
      );
    }
    throw Object.assign(
      new Error(
        `The selected board's Loader did not become ready within 30 seconds${lastError instanceof Error ? `: ${lastError.message}` : "; click Connect to select the board again"}`,
      ),
      { code: "reconnect_required" },
    );
  }
  private async release() {
    const claimed = this.claimed;
    this.claimed = undefined;
    this.input = undefined;
    this.inputPacketSize = 1;
    this.output = undefined;
    const deadline = Math.min(Date.now() + this.cleanupTimeout, this.reconnectDeadline ?? Infinity);
    if (!closingDevices.has(this.current) && this.current.opened && claimed !== undefined) {
      try {
        await within(
          this.current.releaseInterface(claimed),
          Math.max(1, deadline - Date.now()),
          "USB interface cleanup timed out",
        );
      } catch {
        /* Close also releases an interface that disappeared or stalled. */
      }
    }
    try {
      await within(
        closeDevice(this.current),
        Math.max(1, deadline - Date.now()),
        "USB close timed out; reconnect the selected board before continuing",
      );
    } catch (error) {
      this.connected = false;
      this.invalidated = true;
      throw Object.assign(
        new Error(
          "USB cleanup could not confirm the device is closed; reconnect the selected board",
        ),
        { cause: error },
      );
    }
  }
  async close() {
    if (this.disposed) return;
    this.disposed = true;
    this.usb.removeEventListener("disconnect", this.onDisconnect);
    await this.release();
  }
}
