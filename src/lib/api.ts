// Typed bindings for the Rust command layer (src-tauri/src/lib.rs).
import { Channel, invoke } from "@tauri-apps/api/core";

export interface AppInfo { version: string; data_dir: string; os: string; arch: string }

export interface GpuInfo {
  name: string; vendor: string; dedicated_total: number; shared_total: number;
  dedicated_used: number | null; shared_used: number | null; driver_used: number | null; driver_total: number | null;
  util_percent: number | null; temp_c: number | null; power_w: number | null;
}
export interface ProcUsage { pid: number; rss: number; cpu_percent: number; gpu_dedicated: number | null; gpu_shared: number | null }
export interface Snapshot {
  ts_ms: number; cpu_name: string; cpu_threads: number; cpu_percent: number;
  ram_total: number; ram_used: number; ram_available: number; gpus: GpuInfo[]; process: ProcUsage | null;
}

export interface LlamaInstall { dir: string; server_exe: string; backends: string[]; modified: number }
export interface Discovery {
  llama: LlamaInstall[]; ollama_exe: string | null; ollama_models_dir: string | null;
  comfyui_dirs: string[]; gguf_dirs: string[];
}
export interface DeviceInfo { id: string; name: string; total_mib: number; free_mib: number }
export interface LlamaProbe { version: string; devices: DeviceInfo[] }

export interface ModelRow {
  path: string; file_name: string; name: string | null; arch: string | null; quant: string | null;
  size_bytes: number; size_label: string | null; license: string | null; ctx_train: number | null;
  block_count: number | null; embd: number | null; expert_count: number | null;
  is_mmproj: boolean; has_chat_template: boolean; mmproj_path: string | null; measured_tps: number | null;
}
export interface ScanReport { scanned_dirs: number; found: number; added: number; removed: number; skipped: string[] }

export interface Advice {
  is_estimate: boolean; model_bytes: number; mmproj_bytes: number; layers_total: number; per_layer_bytes: number;
  kv_bytes: number; overhead_bytes: number; reserve_bytes: number; vram_free: number; vram_total: number;
  ram_available: number; ctx_size: number; kv_type: string; suggested_gpu_layers: number; fits_fully: boolean;
  ram_needed: number; notes: string[]; alt_ctx_full_offload: number | null; alt_layers_kv_q8: number | null;
}

export interface LaunchParams {
  model_path: string; mmproj_path: string | null;
  /** auto | gpu | cpu; "defer" is set by the app when the projector is left out to keep VRAM for the model. */
  vision: string; device: string; gpu_layers: string; ctx_size: number;
  batch_size: number; ubatch_size: number; threads: number; flash_attn: string; cache_type_k: string;
  cache_type_v: string; cpu_moe: boolean; n_cpu_moe: number; mlock: boolean; no_mmap: boolean;
  tensor_split: string; main_gpu: number | null; fit_target_mib: number | null; parallel: number;
  host: string; port: number; api_key?: string | null; extra_args: string;
}
export interface ServerInfo {
  pid: number; host: string; port: number; base_url: string; model_path: string; model_name: string;
  server_exe: string; command_line: string; status: string; load_ms: number | null; n_ctx: number | null;
  offloaded_layers: string | null; multimodal: boolean; has_api_key: boolean; started_at: string; params: LaunchParams;
}
/** The model runtime as the Rust ModelManager reports it: the single source of truth for every page. */
export interface ModelState {
  phase: "idle" | "loading" | "ready" | "unloading" | "failed";
  seq: number; model_path: string | null; model_name: string | null; info: ServerInfo | null;
  failure: LaunchFailure | null; params: LaunchParams | null; stage: string | null; load_started_ms: number | null;
}
export const idleModel: ModelState = {
  phase: "idle", seq: -1, model_path: null, model_name: null, info: null, failure: null, params: null, stage: null, load_started_ms: null,
};
export interface LaunchFailure { kind: string; message: string; exit_code: number | null; command_line: string; log_tail: string[] }

export interface Sampling {
  temperature: number; top_p: number; top_k: number; min_p: number; repeat_penalty: number; seed: number; max_tokens: number;
}
export const defaultSampling: Sampling = { temperature: 0.7, top_p: 0.95, top_k: 40, min_p: 0.05, repeat_penalty: 1.0, seed: -1, max_tokens: -1 };

export interface ChatStats {
  ttft_ms: number | null; total_ms: number; prompt_tokens: number | null; prompt_ms: number | null; prompt_tps: number | null;
  gen_tokens: number | null; gen_ms: number | null; gen_tps: number | null; cached_tokens: number | null;
  context_tokens: number | null; finish_reason: string | null; server_timings: boolean;
  /** Attached documents too long to send whole: how they were cut down, and the parts sent. */
  doc_mode?: "retrieved" | "head"; doc_sources?: string[]; doc_tokens?: [number, number];
}
export interface AgentStep { kind: "tool_call" | "tool_result" | "tool_error" | "answer"; name: string | null; args: unknown; text: string; ms: number }
export interface AgentOutput { content: string; reasoning: string; steps: AgentStep[]; cancelled: boolean; hit_step_limit: boolean }
export interface McpServer { id: string; name: string; command: string; args: string[]; enabled: boolean; allowed: string[] }
export interface McpTool { name: string; description: string; input_schema: unknown }
export interface DocContext { mode: "full" | "retrieved" | "head"; total_tokens: number; used_tokens: number; prompt: string; sources: string[]; failed: string[] }
export type ChatEvent = { type: "content"; text: string } | { type: "reasoning"; text: string };
export interface ChatReply { content: string; reasoning: string; stats: ChatStats; cancelled: boolean }

/**
 * A chat attachment. New attachments live in the backend store (`id`) and only
 * this record is saved with the message; `data` holds the content inline for
 * messages written before the store existed.
 */
export interface Attachment {
  kind: "image" | "text" | "file"; name: string; data?: string;
  id?: string; size?: number; mime?: string; source?: string; truncated?: boolean;
  thumb?: string | null; chars?: number | null; error?: string | null;
}
export interface AttachLoaded {
  id: string; name: string; kind: "image" | "text" | "file"; size: number; mime: string; source: string;
  truncated: boolean; thumb: string | null; chars: number | null; error: string | null;
}
export interface AttachRefused { name: string; code: string; detail: string }
export interface AttachResult { loaded: AttachLoaded[]; refused: AttachRefused[] }
export interface Conversation { id: string; title: string; model_path: string | null; system_prompt: string; created_at: string; updated_at: string }
export interface Message {
  id: string; conv_id: string; seq: number; role: "user" | "assistant" | "system"; content: string; reasoning: string;
  attachments: Attachment[]; stats: (ChatStats & { model?: string }) | null; created_at: string;
}

export interface BenchConfig { prompt: string; max_tokens: number; runs: number; warmup: boolean }
export interface HardwareUsage {
  samples: number; gpu_name: string | null; vram_total: number | null; proc_vram_dedicated_peak: number | null;
  proc_vram_shared_peak: number | null; gpu_dedicated_peak: number | null; gpu_shared_peak: number | null;
  proc_ram_peak: number | null; cpu_percent_avg: number | null; proc_cpu_percent_avg: number | null;
  gpu_util_avg: number | null; gpu_util_peak: number | null; gpu_temp_peak: number | null;
  gpu_power_avg: number | null; gpu_power_peak: number | null;
}
export interface BenchResult {
  runllama_version: string; started_at: string; model_path: string; model_name: string; command_line: string;
  load_ms: number | null; n_ctx: number | null; offloaded_layers: string | null; config: BenchConfig; runs: ChatStats[];
  summary: { runs: number; prompt_tps_avg: number | null; gen_tps_avg: number | null; gen_tps_min: number | null; gen_tps_max: number | null; ttft_ms_avg: number | null; gen_tokens_total: number; total_ms: number };
  hardware: HardwareUsage; cpu_name: string; ram_total: number;
}
export interface BenchmarkRow { id: number; model_path: string; model_name: string; created_at: string; result: BenchResult }
export interface BenchProgress { run: number; total: number; stats: ChatStats }


// ---- Hugging Face ----------------------------------------------------------
export interface RepoSummary {
  id: string; downloads: number; likes: number; last_modified: string | null; gated: string;
  pipeline: string | null; tags: string[]; vision: boolean;
}
export interface RepoFile { path: string; size: number; sha256: string | null; kind: "model" | "mmproj" | "other"; quant: string | null; shard: [number, number] | null }
export interface FileOption { key: string; label: string; kind: "model" | "mmproj"; quant: string | null; files: string[]; size: number; complete: boolean }
export interface RepoDetail {
  id: string; revision: string; gated: string; license: string | null; architecture: string | null;
  params: number | null; context_length: number | null; vision: boolean; files: RepoFile[]; options: FileOption[];
}
export interface DlTask {
  id: string; repo: string; revision: string; file: string; dest: string; size: number; sha256: string | null;
  downloaded: number; state: "queued" | "running" | "paused" | "verifying" | "done" | "failed" | "cancelled";
  error: string | null; verified: boolean; speed_bps: number; eta_s: number | null; created_at: string; finished_at: string | null;
}
export interface PoolBudget { is_estimate: boolean; need: number; vram_free: number; ram_available: number; available: number; ok: boolean }
export interface MoveReport { from: string; to: string; files: number; bytes: number; method: string; ok: boolean; error: string | null; skipped_links: string[]; left_behind: string[]; at: string }
export interface StorageInfo {
  root: string; is_default: boolean; free_bytes: number | null; parts: [string, number][];
  pending_move_to: string | null; last_move: MoveReport | null; overridden: boolean;
}
export interface Residue { path: string; size: number; reason: "old_binary" | "leftover" }
export interface CleanupReport { removed: string[]; freed: number; failed: [string, string][]; refused: string[] }
export interface TuneConfig { prompt_tokens: number; gen_tokens: number; gen_runs: number; max_trials: number }
export interface TuneTrial {
  label: string; changes: string[]; params: LaunchParams; load_ms: number | null; load_disk_read: number | null; offloaded_layers: string | null;
  prompt_tokens: number | null; pp_tps: number | null; tg_tps: number | null; ttft_ms: number | null; hardware: HardwareUsage; error: string | null;
}
export interface TuneResult { model_path: string; started_at: string; config: TuneConfig; trials: TuneTrial[]; best: number | null; cancelled: boolean }
export interface TuneProgress { done: number; total: number; trial: TuneTrial }
export interface DlConfig { max_parallel: number; limit_bps: number }
export interface HubSettings { download_dir: string; free_bytes: number | null; config: DlConfig; has_token: boolean }
export interface EnqueueReport { added: string[]; skipped: { file: string; reason: string; path: string | null }[] }


// ---- API management (RunLlama's own API server) ----
export interface ApiLimits {
  daily_tokens: number | null; monthly_tokens: number | null; total_tokens: number | null;
  rpm: number | null; tpm: number | null; max_concurrent: number | null;
}
export interface QuotaUsage { day: string; day_tokens: number; month: string; month_tokens: number; total_tokens: number }
export interface ApiKey {
  id: string; name: string; hint: string; status: "active" | "disabled" | "revoked";
  created_at: string; rotated_at: string | null; last_used_at: string | null; expires_at: number | null;
  models: string[]; limits: ApiLimits; quota: QuotaUsage;
}
export interface KeySpec { name: string; expires_at: number | null; models: string[]; limits: ApiLimits }
export interface IssuedKey { key: ApiKey; secret: string }
export interface UsageRow {
  period: string; requests: number; ok: number; errors: number; rejected: number;
  prompt_tokens: number; completion_tokens: number; latency_ms: number; gen_tokens: number; gen_ms: number;
}
export interface KeyStats {
  total: UsageRow; avg_tps: number | null; avg_latency_ms: number | null; success_rate: number | null;
  daily: UsageRow[]; monthly: UsageRow[];
}
export interface GatewayConfig { port: number; lan: boolean; autostart: boolean }
export interface GatewayStatus {
  running: boolean; host: string; port: number; base_url: string; lan: boolean; started_at: string | null;
  inflight: number; auth_failures: number; models: string[];
}
export interface ApiOverview { status: GatewayStatus; config: GatewayConfig }

export const api = {
  appInfo: () => invoke<AppInfo>("app_info"),
  storageInfo: () => invoke<StorageInfo>("storage_info"),
  storageMove: (newRoot: string) => invoke<StorageInfo>("storage_move", { newRoot }),
  storageCancelMove: () => invoke<StorageInfo>("storage_cancel_move"),
  appRestart: () => invoke<void>("app_restart"),
  cleanupScan: () => invoke<Residue[]>("cleanup_scan"),
  cleanupRemove: (paths: string[]) => invoke<CleanupReport>("cleanup_remove", { paths }),
  settingsAll: () => invoke<Record<string, string>>("settings_all"),
  settingsSet: (key: string, value: string) => invoke<void>("settings_set", { key, value }),
  hwSnapshot: () => invoke<Snapshot>("hw_snapshot"),
  hubSearch: (query: string, sort: string, limit = 40) => invoke<RepoSummary[]>("hub_search", { query, sort, limit }),
  hubRepo: (id: string) => invoke<RepoDetail>("hub_repo", { id }),
  hubSettings: () => invoke<HubSettings>("hub_settings"),
  hubSettingsSet: (downloadDir: string | null, config: DlConfig | null) => invoke<HubSettings>("hub_settings_set", { downloadDir, config }),
  hubTokenSet: (token: string | null) => invoke<boolean>("hub_token_set", { token }),
  hubEnqueue: (repo: string, files: RepoFile[], force = false) => invoke<EnqueueReport>("hub_enqueue", { repo, files, force }),
  hubDownloads: () => invoke<DlTask[]>("hub_downloads"),
  hubAction: (id: string, action: "pause" | "resume" | "cancel" | "remove") => invoke<void>("hub_action", { id, action }),
  hubReveal: (id: string) => invoke<void>("hub_reveal", { id }),
  discovery: (refresh: boolean) => invoke<Discovery>("discovery", { refresh }),
  backendProbe: (serverExe: string) => invoke<LlamaProbe>("backend_probe", { serverExe }),
  activeServerExe: () => invoke<string>("active_server_exe"),
  modelsList: () => invoke<ModelRow[]>("models_list"),
  modelsScan: () => invoke<ScanReport>("models_scan"),
  attachmentsRead: (paths: string[]) => invoke<AttachResult>("attachments_read", { paths }),
  agentRun: (messages: unknown[], sampling: Sampling, docs: { id: string; name: string; mime: string }[], useMcp: boolean, maxSteps: number, onStep: (s: AgentStep) => void) => {
    const ch = new Channel<AgentStep>();
    ch.onmessage = onStep;
    return invoke<AgentOutput>("agent_run", { messages, sampling, docs, useMcp, maxSteps, onStep: ch });
  },
  agentCancel: () => invoke<void>("agent_cancel"),
  mcpServers: () => invoke<McpServer[]>("mcp_servers"),
  mcpSave: (config: McpServer) => invoke<McpServer>("mcp_save", { config }),
  mcpRemove: (id: string) => invoke<void>("mcp_remove", { id }),
  mcpSetAllowed: (id: string, tools: string[]) => invoke<void>("mcp_set_allowed", { id, tools }),
  mcpTools: (id: string) => invoke<McpTool[]>("mcp_tools", { id }),
  mcpStop: (id: string) => invoke<void>("mcp_stop", { id }),
  docContext: (docs: { id: string; name: string; mime: string }[], query: string, budget: number) =>
    invoke<DocContext>("doc_context", { docs, query, budget }),
  attachmentBytes: (name: string, bytes: Uint8Array) =>
    invoke<AttachResult>("attachment_bytes", bytes, { headers: { "x-name": encodeURIComponent(name) } }),
  attachmentPayload: (id: string) => invoke<string>("attachment_payload", { id }),
  attachmentOriginal: (id: string) => invoke<ArrayBuffer>("attachment_original", { id }),
  attachmentSave: (dest: string, src: { id?: string; dataUrl?: string }) => invoke<void>("attachment_save", { dest, id: src.id ?? null, dataUrl: src.dataUrl ?? null }),
  clipboardReadText: () => invoke<string>("clipboard_read_text"),
  clipboardWriteText: (text: string) => invoke<void>("clipboard_write_text", { text }),
  clipboardWriteImage: (src: { id?: string; dataUrl?: string }) => invoke<void>("clipboard_write_image", { id: src.id ?? null, dataUrl: src.dataUrl ?? null }),
  revealPath: (path: string) => invoke<void>("reveal_path", { path }),
  openExternal: (url: string) => invoke<void>("open_external", { url }),
  saveTextFile: (path: string, content: string) => invoke<void>("save_text_file", { path, content }),
  modelDirs: () => invoke<string[]>("model_dirs"),
  modelDirAdd: (path: string) => invoke<ScanReport>("model_dir_add", { path }),
  modelDirRemove: (path: string) => invoke<void>("model_dir_remove", { path }),
  modelImport: (path: string) => invoke<ModelRow>("model_import", { path }),
  modelDelete: (path: string, deleteFile: boolean) => invoke<void>("model_delete", { path, deleteFile }),
  advise: (modelPath: string, ctx: number, kvType: string) => invoke<Advice>("advise", { modelPath, ctx, kvType }),
  profileGet: (modelPath: string) => invoke<LaunchParams>("profile_get", { modelPath }),
  profileSave: (params: LaunchParams) => invoke<void>("profile_save", { params }),
  commandPreview: (params: LaunchParams) => invoke<string>("command_preview", { params }),
  /** Returns as soon as the request is accepted; progress arrives as `model-state` events. */
  serverStart: (params: LaunchParams) => invoke<ModelState>("server_start", { params }),
  modelState: () => invoke<ModelState>("model_state"),
  serverStop: () => invoke<boolean>("server_stop"),
  serverInfo: () => invoke<ServerInfo | null>("server_info"),
  serverLog: () => invoke<string[]>("server_log"),
  serverApiKey: () => invoke<string | null>("server_api_key"),
  apiOverview: () => invoke<ApiOverview>("api_overview"),
  apiConfigSet: (config: GatewayConfig) => invoke<ApiOverview>("api_config_set", { config }),
  apiServerStart: () => invoke<ApiOverview>("api_server_start"),
  apiServerStop: () => invoke<ApiOverview>("api_server_stop"),
  apiServerRestart: () => invoke<ApiOverview>("api_server_restart"),
  apiKeysList: () => invoke<ApiKey[]>("api_keys_list"),
  apiKeyCreate: (spec: KeySpec) => invoke<IssuedKey>("api_key_create", { spec }),
  apiKeyUpdate: (id: string, spec: KeySpec) => invoke<ApiKey>("api_key_update", { id, spec }),
  apiKeyReset: (id: string) => invoke<IssuedKey>("api_key_reset", { id }),
  apiKeySetEnabled: (id: string, enabled: boolean) => invoke<ApiKey>("api_key_set_enabled", { id, enabled }),
  apiKeyRevoke: (id: string) => invoke<ApiKey>("api_key_revoke", { id }),
  apiKeyDelete: (id: string) => invoke<void>("api_key_delete", { id }),
  apiKeyResetUsage: (id: string, history: boolean) => invoke<ApiKey>("api_key_reset_usage", { id, history }),
  apiStats: (id: string | null, days: number) => invoke<KeyStats>("api_stats", { id, days }),
  poolBudget: (params: LaunchParams) => invoke<PoolBudget>("pool_budget", { params }),
  poolLoad: (params: LaunchParams) => invoke<ModelState[]>("pool_load", { params }),
  poolStop: (modelPath: string) => invoke<ModelState[]>("pool_stop", { modelPath }),
  poolList: () => invoke<ModelState[]>("pool_list"),
  chatSend: (messages: unknown[], sampling: Sampling, onEvent: (e: ChatEvent) => void, modelPath: string | null = null) => {
    const ch = new Channel<ChatEvent>();
    ch.onmessage = onEvent;
    return invoke<ChatReply>("chat_send", { messages, sampling, modelPath, onEvent: ch });
  },
  chatCancel: () => invoke<void>("chat_cancel"),
  convList: () => invoke<Conversation[]>("conv_list"),
  convCreate: (title: string, modelPath: string | null, systemPrompt: string) => invoke<Conversation>("conv_create", { title, modelPath, systemPrompt }),
  convUpdate: (id: string, patch: { title?: string; systemPrompt?: string; modelPath?: string }) => invoke<void>("conv_update", { id, ...patch }),
  convDelete: (id: string) => invoke<void>("conv_delete", { id }),
  convMessages: (id: string) => invoke<Message[]>("conv_messages", { id }),
  msgAdd: (convId: string, role: string, content: string, reasoning: string, attachments: Attachment[], stats: unknown | null) =>
    invoke<Message>("msg_add", { convId, role, content, reasoning, attachments, stats }),
  msgTruncate: (convId: string, fromSeq: number, inclusive: boolean) => invoke<void>("msg_truncate", { convId, fromSeq, inclusive }),
  benchRun: (config: BenchConfig, onProgress: (p: BenchProgress) => void) => {
    const ch = new Channel<BenchProgress>();
    ch.onmessage = onProgress;
    return invoke<BenchmarkRow>("bench_run", { config, onProgress: ch });
  },
  benchCancel: () => invoke<void>("bench_cancel"),
  autotuneRun: (params: LaunchParams, config: TuneConfig, onProgress: (p: TuneProgress) => void) => {
    const ch = new Channel<TuneProgress>();
    ch.onmessage = onProgress;
    return invoke<TuneResult>("autotune_run", { params, config, onProgress: ch });
  },
  autotuneCancel: () => invoke<void>("autotune_cancel"),
  autotuneLast: () => invoke<TuneResult | null>("autotune_last"),
  benchList: () => invoke<BenchmarkRow[]>("bench_list"),
  benchDelete: (id: number) => invoke<void>("bench_delete", { id }),
  benchExport: (id: number, format: "json" | "csv" | "log", path: string) => invoke<void>("bench_export", { id, format, path }),
};

/** Tauri rejects with either a string or a structured LaunchFailure. */
export function errText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e && typeof e === "object" && "message" in e) return String((e as { message: unknown }).message);
  return String(e);
}
