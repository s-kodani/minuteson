import test from "node:test";
import assert from "node:assert/strict";
import { withJobProgress, type AnalysisJob } from "../src/analysis-state.ts";

const job: AnalysisJob = { id: "job", state: "running", completedUnits: 2, totalUnits: 3, errorCode: null, outputAnalysisId: null, pauseReason: null, specHash: "a", retryOfJobId: null, attempt: 1 };

test("job progress: an older amount or another attempt never replaces the listed job", () => {
  const jobs = [job];
  for (const stale of [{ ...job, completedUnits: 1 }, { ...job, attempt: 2, completedUnits: 3 }, null]) {
    assert.equal(withJobProgress(jobs, stale), jobs);
  }
  assert.equal(withJobProgress(jobs, { ...job, completedUnits: 3 })[0].completedUnits, 3);
});
