/**
 * Tool registry assembly — builtin + TodoWrite + agent orchestration tools.
 */
import { ToolRegistry, registerBuiltinTools } from './tools.js'
import { TodoWriteTool } from './todo.js'
import { agentTools, TaskRegistry, type SubAgentHost } from './agents.js'

/**
 * Build the full tool registry: read/write/glob/grep/bash + TodoWrite
 * + agent orchestration (SpawnAgent/worker/TaskStatus) bound to the given host.
 */
export function makeMainRegistry(host: SubAgentHost): ToolRegistry {
  const registry = new ToolRegistry()
  registerBuiltinTools(registry)
  registry.register(new TodoWriteTool())
  const taskRegistry = new TaskRegistry()
  for (const t of agentTools(host, taskRegistry)) registry.register(t)
  return registry
}