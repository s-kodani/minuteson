export interface DiarizationEngine {
  executablePath: string; segmentationModelPath: string; embeddingModelPath: string;
  runtimeLibraryPaths: string[]; threads: number; clusterThresholdMilli: number;
  windowShiftMilli: number; minDurationOnMs: number; minDurationOffMs: number;
  /** 省略は sherpa-onnx。 */
  backend?: string;
}
/** バックエンドごとにできること（`get_diarization_backends`）。画面はモデル名で分岐しない。 */
export interface DiarizationBackend {
  id: string;
  /** 指定できる話者数の上限。null は人数を指定できない。 */
  maxRequestedSpeakers: number | null;
  maxDetectedSpeakers: number;
  usesClusterThreshold: boolean;
}
export function diarizationBackend(backends: unknown, engine: DiarizationEngine): DiarizationBackend {
  const id = engine.backend ?? "sherpa-onnx";
  const found = Array.isArray(backends) ? (backends as DiarizationBackend[]).find(item => item?.id === id) : undefined;
  const max = found?.maxRequestedSpeakers;
  if (!found || max !== null && !(Number.isInteger(max) && (max as number) >= 1) || typeof found.usesClusterThreshold !== "boolean") throw Error("話者分離モデルの対応内容を確認できません。");
  return found;
}
export interface DiarizationPreferences { standard: DiarizationEngine; highAccuracy: DiarizationEngine }
/** 話者分離のモデルを選んでいるか。ファイルの照合は実行の受付で行う。 */
export function diarizationInstalled(engine: DiarizationEngine): boolean {
  // executablePathは、ライブラリを読み込むモデル（Nemotron）だけが持つ。
  return !!engine.segmentationModelPath && !!engine.embeddingModelPath;
}
