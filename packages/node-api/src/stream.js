// `stream`: Node's streams, from the Node streams team's port (readable-stream). As in Node, the
// module is the legacy `Stream` class with the stream classes and helpers on it.
import rs from "readable-stream";
import promises from "readable-stream/lib/stream/promises.js";

const Stream = rs.Stream;
for (const key of [
  "Readable",
  "Writable",
  "Duplex",
  "Transform",
  "PassThrough",
  "pipeline",
  "finished",
  "addAbortSignal",
  "compose",
  "destroy",
  "isDisturbed",
  "isErrored",
  "isReadable",
]) {
  if (rs[key] !== undefined) Stream[key] = rs[key];
}
Stream.Stream = Stream;
Object.defineProperty(Stream, "promises", { value: promises, enumerable: true });
Stream.isWritable = (s) => Boolean(s?.writable && !s.destroyed && !s.writableEnded);
Stream.getDefaultHighWaterMark = (objectMode) => (objectMode ? 16 : 64 * 1024);
Stream.setDefaultHighWaterMark = () => {};

export { promises };
export default Stream;
