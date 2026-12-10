// `os`: fixed facts about the sandbox. Nothing here reads the host.
const os = {
  EOL: "\n",
  devNull: "/dev/null",
  constants: { signals: {}, errno: {}, priority: {} },
  arch: () => "x64",
  platform: () => "linux",
  type: () => "Linux",
  release: () => "6.0.0",
  version: () => "#1 SMP",
  machine: () => "x86_64",
  hostname: () => "sandbox",
  homedir: () => "/workspace",
  tmpdir: () => "/tmp",
  endianness: () => "LE",
  uptime: () => Math.floor(performance.now() / 1000),
  loadavg: () => [0, 0, 0],
  totalmem: () => 2 ** 31,
  freemem: () => 2 ** 30,
  availableParallelism: () => 1,
  cpus: () => [
    { model: "sandbox", speed: 0, times: { user: 0, nice: 0, sys: 0, idle: 0, irq: 0 } },
  ],
  networkInterfaces: () => ({}),
  userInfo: () => ({ uid: 0, gid: 0, username: "sandbox", homedir: "/workspace", shell: null }),
  getPriority: () => 0,
  setPriority: () => {},
};

export default os;
