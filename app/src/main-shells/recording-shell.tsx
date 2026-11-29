import type { ComponentProps, ReactNode } from "react";
import { RecordingWorkspace } from "../recording-workspace";
import { IssueNotice } from "../toast";

export interface RecordingShellProps {
  preparation: ComponentProps<typeof RecordingWorkspace>["preparation"];
  meeting: { title: string } | null;
  snapshot: ComponentProps<typeof RecordingWorkspace>["snapshot"];
  owner: string | null;
  locked: boolean;
  canStart: boolean;
  canStop: boolean;
  actions: {
    setTitle: (title: string) => void;
    start: () => void;
    stop: (source: HTMLButtonElement) => void;
    openSettings: () => void;
    confirmResult: () => void;
  };
  inputs: ReactNode;
  activeMicrophone: ReactNode;
  test: ReactNode;
  errors: { capture: string; confirmation: string; meeting: string };
}

export function RecordingShell({
  preparation, meeting, snapshot, owner, locked, canStart, canStop,
  actions, inputs, activeMicrophone, test, errors,
}: RecordingShellProps) {
  return <RecordingWorkspace
    preparation={preparation}
    title={meeting?.title ?? preparation?.title ?? "録音対象を確認してください"}
    snapshot={snapshot}
    owner={owner}
    locked={locked}
    canStart={canStart}
    canStop={canStop}
    onTitle={actions.setTitle}
    onStart={actions.start}
    onStop={actions.stop}
    onSettings={actions.openSettings}
    onConfirmResult={actions.confirmResult}
    inputs={inputs}
    activeMicrophone={activeMicrophone}
    test={test}
    notices={<>
      <IssueNotice scope="main" type="recording-command" label="録音の操作" message={errors.capture} />
      <IssueNotice scope="main" type="recording-confirmation" label="録音終了の確認" message={errors.confirmation} />
      <IssueNotice scope="main" type="meeting-operation" label="会議の操作" message={errors.meeting} />
    </>}
  />;
}
