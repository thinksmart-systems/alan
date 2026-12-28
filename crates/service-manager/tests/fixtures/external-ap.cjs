// Appended to stdio.cjs before the single executable is staged.
const net = require('node:net');
const { EventEmitter, once } = require('node:events');
const signal = new EventEmitter();
const state = { items: [], commits: 0, has_runtime_cred: Boolean(process.env.SCOPED_RUNTIME_TOKEN) };
let events = Buffer.alloc(0);

async function commit(bytes) {
  const text = new TextDecoder('utf-8', { fatal: true }).decode(bytes).trim();
  const [verb, host, port] = text.split(' ');
  const arg = text.slice(verb.length).trim();
  if (!arg) return 'bad_request';
  try {
    switch (verb) {
      case 'add':
        state.items.push(arg);
        const row = { seq: ++state.commits, item: arg };
        events = Buffer.concat([events, Buffer.from(JSON.stringify(row) + '\n')]);
        signal.emit('commit');
        return;
      case 'probe_net': {
        const socket = net.connect(Number(port), host);
        socket.setTimeout(2000, () => socket.destroy(new Error('timeout')));
        try { await once(socket, 'connect'); } finally { socket.destroy(); }
        return;
      }
      case 'probe_write': fs.writeFileSync(arg, 'escaped'); return;
      case 'probe_read': {
        const fd = fs.openSync(arg, 'r');
        try { fs.readSync(fd, Buffer.alloc(32)); } finally { fs.closeSync(fd); }
        return;
      }
      default: return 'bad_request';
    }
  } catch { return 'no_access'; }
}

const status = () => Buffer.from(JSON.stringify(state));
const files = {
  ctl: { data: Buffer.from('add <item> | probe_net <host> <port> | probe_write <path> | probe_read <path>\n'), commit },
  status: { read: status, length: () => status().length, version: () => state.commits },
  events: {
    kind: 'stream', length: () => events.length,
    read: async offset => {
      if (offset >= events.length) {
        const controller = new AbortController();
        const timer = setTimeout(() => controller.abort(), 5000);
        try { await once(signal, 'commit', { signal: controller.signal }); }
        catch (error) { if (error.name !== 'AbortError') throw error; }
        finally { clearTimeout(timer); }
      }
      return events;
    },
  },
  huge: { data: Buffer.alloc(2048, 'h') },
  slow: { length: () => 2, read: async () => { await delay(2200); return Buffer.from('ok'); } },
};
if (process.env.BOOT_SENTINEL) fs.writeFileSync(process.env.BOOT_SENTINEL, 'started\n');
if (process.env.ALAN_FILESERVER_SOCKET) {
  net.createServer(socket => serveAp(files, socket, socket)).listen(process.env.ALAN_FILESERVER_SOCKET);
} else {
  serveAp(files);
}
