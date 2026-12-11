// `readline` and `readline/promises`: line-by-line reading of a stream (`process.stdin`, a child
// process's output, a file stream). No terminal: no history, completion or key handling, so it
// behaves as Node's does with `terminal: false`.
import { EventEmitter } from "node:events";
import { StringDecoder } from "node:string_decoder";

export class Interface extends EventEmitter {
  constructor(input, output, completer, terminal) {
    super();
    const options = input?.input !== undefined ? input : { input, output, completer, terminal };
    this.input = options.input;
    this.output = options.output;
    this.terminal = false;
    this.line = "";
    this.cursor = 0;
    this.closed = false;
    this.paused = false;
    this.crlfDelay = Math.max(100, options.crlfDelay ?? 100);
    this.historySize = 0;
    this._prompt = options.prompt ?? "> ";
    this._questions = [];
    this._buffer = "";
    this._decoder = new StringDecoder("utf8");
    this._onData = (chunk) =>
      this._push(typeof chunk === "string" ? chunk : this._decoder.write(chunk));
    this._onEnd = () => {
      this._push(this._decoder.end());
      if (this._buffer.length > 0) this._line(this._buffer);
      this._buffer = "";
      this.close();
    };
    if (this.input) {
      this.input.on("data", this._onData);
      this.input.on("end", this._onEnd);
      this.input.resume?.();
    }
    if (options.signal) {
      if (options.signal.aborted) queueMicrotask(() => this.close());
      else options.signal.addEventListener("abort", () => this.close(), { once: true });
    }
  }

  _push(text) {
    this._buffer += text;
    const lines = this._buffer.split(/\r\n|\n|\r(?!$)/);
    this._buffer = lines.pop();
    for (const line of lines) this._line(line);
  }

  _line(line) {
    const question = this._questions.shift();
    if (question) question(line);
    else this.emit("line", line);
  }

  getPrompt() {
    return this._prompt;
  }

  setPrompt(prompt) {
    this._prompt = String(prompt);
  }

  prompt() {
    if (this.closed) throw errClosed();
    this.output?.write?.(this._prompt);
  }

  question(query, options, cb) {
    cb = typeof options === "function" ? options : cb;
    if (this.closed) throw errClosed();
    this.output?.write?.(String(query));
    this._questions.push((answer) => cb?.(answer));
  }

  write(data) {
    if (this.closed) throw errClosed();
    if (typeof data === "string") this._push(data);
  }

  pause() {
    if (this.paused) return this;
    this.paused = true;
    this.input?.pause?.();
    this.emit("pause");
    return this;
  }

  resume() {
    if (!this.paused) return this;
    this.paused = false;
    this.input?.resume?.();
    this.emit("resume");
    return this;
  }

  close() {
    if (this.closed) return;
    this.closed = true;
    this.input?.removeListener?.("data", this._onData);
    this.input?.removeListener?.("end", this._onEnd);
    this.emit("close");
  }

  getCursorPos() {
    return { rows: 0, cols: this.cursor };
  }

  // Lines as they arrive, until the interface closes. Lines read before iteration starts are kept.
  [Symbol.asyncIterator]() {
    const queue = [];
    let wake = null;
    let done = this.closed;
    this.on("line", (line) => {
      queue.push(line);
      wake?.();
    });
    this.once("close", () => {
      done = true;
      wake?.();
    });
    const rl = this;
    return (async function* () {
      try {
        while (true) {
          if (queue.length > 0) yield queue.shift();
          else if (done) return;
          else await new Promise((resolve) => (wake = resolve));
          wake = null;
        }
      } finally {
        rl.close();
      }
    })();
  }

  [Symbol.dispose]() {
    this.close();
  }
}

function errClosed() {
  const err = new Error("readline was closed");
  err.code = "ERR_USE_AFTER_CLOSE";
  return err;
}

export function createInterface(input, output, completer, terminal) {
  return new Interface(input, output, completer, terminal);
}

// readline/promises: question() returns a promise.
class PromisesInterface extends Interface {
  question(query, options = {}) {
    return new Promise((resolve, reject) => {
      if (options.signal?.aborted) {
        reject(options.signal.reason);
        return;
      }
      super.question(query, resolve);
    });
  }
}

const terminal = {
  clearLine: (_stream, _dir, cb) => (cb?.(), true),
  clearScreenDown: (_stream, cb) => (cb?.(), true),
  cursorTo: (_stream, _x, _y, cb) => ((typeof _y === "function" ? _y : cb)?.(), true),
  moveCursor: (_stream, _dx, _dy, cb) => (cb?.(), true),
  emitKeypressEvents: () => {},
};

export const promises = {
  Interface: PromisesInterface,
  createInterface: (input, output, completer, terminalOption) =>
    new PromisesInterface(input, output, completer, terminalOption),
  Readline: class Readline {
    constructor(stream) {
      this.stream = stream;
    }
    clearLine() {
      return this;
    }
    clearScreenDown() {
      return this;
    }
    cursorTo() {
      return this;
    }
    moveCursor() {
      return this;
    }
    commit() {
      return Promise.resolve();
    }
    rollback() {
      return this;
    }
  },
};

export default { Interface, createInterface, promises, ...terminal };
