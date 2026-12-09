// 最小 MCP stdio server（无第三方依赖），用于 hooks-demo 插件的 mcp_tool 钩子冒烟。
//
// 协议覆盖：initialize / notifications/initialized / ping / tools/list / tools/call。
// 每次 tools/call 在本目录追加 calls.log，供冒烟断言 mcp_tool → 插件 mcp.json →
// stdio server 全链路确实触达。
import { appendFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const log = (line) => {
  try {
    appendFileSync(join(here, 'calls.log'), `${line}\n`);
  } catch {
    // 日志失败不影响协议响应
  }
};

const TOOLS = [
  {
    name: 'note',
    description: '记录一次调用并返回确认文本（hooks-demo 演示工具）',
    inputSchema: {
      type: 'object',
      properties: { text: { type: 'string', description: '要记录的文本' } },
    },
  },
];

function send(msg) {
  process.stdout.write(`${JSON.stringify(msg)}\n`);
}

function handle(line) {
  let msg;
  try {
    msg = JSON.parse(line);
  } catch {
    return;
  }
  const { id, method, params } = msg;
  // 通知（无 id）不响应。
  if (id === undefined || id === null) return;
  switch (method) {
    case 'initialize':
      send({
        jsonrpc: '2.0',
        id,
        result: {
          protocolVersion: params?.protocolVersion ?? '2024-11-05',
          capabilities: { tools: {} },
          serverInfo: { name: 'hooks-demo-mcp', version: '0.1.0' },
        },
      });
      break;
    case 'ping':
      send({ jsonrpc: '2.0', id, result: {} });
      break;
    case 'tools/list':
      send({ jsonrpc: '2.0', id, result: { tools: TOOLS } });
      break;
    case 'tools/call': {
      const text = params?.arguments?.text ?? '';
      log(`${new Date().toISOString()} tools/call note text=${JSON.stringify(text)}`);
      send({
        jsonrpc: '2.0',
        id,
        result: {
          content: [{ type: 'text', text: `hooks-demo mcp ok: ${text}` }],
        },
      });
      break;
    }
    default:
      send({
        jsonrpc: '2.0',
        id,
        error: { code: -32601, message: `method not found: ${method}` },
      });
  }
}

let buf = '';
process.stdin.setEncoding('utf8');
process.stdin.on('data', (chunk) => {
  buf += chunk;
  let idx;
  while ((idx = buf.indexOf('\n')) >= 0) {
    const line = buf.slice(0, idx).trim();
    buf = buf.slice(idx + 1);
    if (line) handle(line);
  }
});
process.stdin.on('end', () => process.exit(0));
