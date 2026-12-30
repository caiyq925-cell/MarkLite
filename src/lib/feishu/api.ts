import { invoke } from "@tauri-apps/api/core";
import type {
  AuthPollResult,
  ConversionMode,
  ConvertResult,
  FeishuError,
  Overview,
} from "./types";

export function normalizeFeishuError(error: unknown): FeishuError {
  if (error && typeof error === "object") {
    const candidate = error as Partial<FeishuError>;
    if (typeof candidate.message === "string" && candidate.message.trim()) {
      return {
        code: candidate.code ?? "unknown",
        message: candidate.message,
        needAuth: candidate.needAuth === true,
      };
    }
  }
  if (typeof error === "string" && error.trim()) {
    return { code: "unknown", message: error, needAuth: false };
  }
  return { code: "unknown", message: "操作失败，请稍后重试", needAuth: false };
}

export function getFeishuOverview(): Promise<Overview> {
  return invoke<Overview>("feishu_get_overview");
}

export function getFeishuAuthStatus(): Promise<{
  authorized: boolean;
  hasAccessToken: boolean;
  hasRefreshToken: boolean;
  accessExpiresIn: number;
  refreshExpiresIn: number;
  grantedScopes: string[];
}> {
  return invoke("feishu_auth_status");
}

export function startFeishuAuth(force = false): Promise<AuthPollResult> {
  return invoke<AuthPollResult>("feishu_start_auth", { force });
}

export function pollFeishuAuth(sessionId: string): Promise<AuthPollResult> {
  return invoke<AuthPollResult>("feishu_poll_auth", { sessionId });
}

export function logoutFeishu(): Promise<void> {
  return invoke<void>("feishu_logout");
}

export function convertFeishuDocument(url: string, mode: ConversionMode): Promise<ConvertResult> {
  return invoke<ConvertResult>("feishu_convert", { url, mode });
}

export function deleteFeishuVersion(id: string): Promise<Overview> {
  return invoke<Overview>("feishu_delete_version", { id });
}

export function deleteFeishuDocument(documentId: string): Promise<Overview> {
  return invoke<Overview>("feishu_delete_document", { documentId });
}

export function pickFeishuOutputDir(): Promise<string | null> {
  return invoke<string | null>("feishu_pick_output_dir");
}

export function setFeishuOutputDir(path: string | null): Promise<Overview> {
  return invoke<Overview>("feishu_set_output_dir", { path });
}
