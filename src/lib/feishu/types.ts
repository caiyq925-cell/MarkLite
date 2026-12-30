export interface FeishuError {
  code: string;
  message: string;
  needAuth: boolean;
}

export interface AuthPrompt {
  verificationUrl: string;
  qrSvg: string;
  expiresIn: number;
  intervalSeconds: number;
}

export interface AuthPollResult {
  sessionId: string;
  stage: string;
  status: "qr" | "pending" | "authorized" | "error";
  prompt: AuthPrompt | null;
  retryAfterMs: number | null;
  message: string | null;
}

export interface ConversionRecord {
  id: string;
  documentId: string;
  url: string;
  title: string;
  outputPath: string;
  convertedAt: number;
  convertedAtText: string;
  versionNo: number;
  bytes: number;
  imageCount: number;
  warnings: string[];
}

export interface Overview {
  history: ConversionRecord[];
  outputDir: string;
  customOutputDir: boolean;
}

export interface ConvertResult {
  record: ConversionRecord;
}

export type ConversionMode = "new_version" | "overwrite_latest";
