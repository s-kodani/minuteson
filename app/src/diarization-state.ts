export interface DiarizationEngine {
  executablePath: string; segmentationModelPath: string; embeddingModelPath: string;
  runtimeLibraryPaths: string[]; threads: number; clusterThresholdMilli: number;
  windowShiftMilli: number; minDurationOnMs: number; minDurationOffMs: number;
}
export interface DiarizationPreferences { standard: DiarizationEngine; highAccuracy: DiarizationEngine }
/** 話者分離のモデルを選んでいるか。ファイルの照合は実行の受付で行う。 */
export function diarizationInstalled(engine: DiarizationEngine): boolean {
  return !!engine.executablePath && !!engine.segmentationModelPath && !!engine.embeddingModelPath;
}
