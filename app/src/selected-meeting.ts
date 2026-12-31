import { useCallback, useRef, useState } from "react";
import type { CaptureMeeting } from "./capture-actions";
import { invoke } from "./ipc.ts";

const readMeeting = (id: string) => invoke<CaptureMeeting | null>("get_meeting", { id });

/** 開いている会議。操作や裏の変化の後の読み直しは `reloadSelected` を通す。 */
export function useSelectedMeeting() {
  const [selectedMeeting, setSelectedMeeting] = useState<CaptureMeeting | null>(null);
  const selected = useRef(selectedMeeting); selected.current = selectedMeeting;
  /** 開いている会議を読み直して反映し、読んだ内容を返す。開いていないときと、
   * 読んでいる間に別の会議へ切り替わったときは、反映せずに undefined を返す。 */
  const reloadSelected = useCallback(async (read = readMeeting) => {
    const id = selected.current?.id;
    if (!id) return undefined;
    try {
      const meeting = await read(id);
      if (selected.current?.id !== id) return undefined;
      setSelectedMeeting(meeting);
      return meeting;
    } catch (cause) {
      if (selected.current?.id !== id) return undefined;
      throw cause;
    }
  }, []);
  return { selectedMeeting, setSelectedMeeting, selected, reloadSelected };
}
