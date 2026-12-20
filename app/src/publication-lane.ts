/** 文字起こしの反映を 1 本の列で実行する。
 * 読み取り中に届いた合図は捨てず、終わった後にもう一度だけ読む。捨てると次の定期照会まで反映が待たされ、
 * 隠れた画面では定期照会が 1 分に 1 回まで間引かれる。 */
export function createPublicationLane(read: () => Promise<void>) {
  let running = false, again = false;
  const occupy = async (work: () => Promise<void>) => {
    running = true;
    try {
      await work();
      while (again) { again = false; await read(); }
    } finally { running = false; }
  };
  return {
    /** 反映待ちを読む合図。 */
    refresh: async (): Promise<void> => {
      if (running) { again = true; return; }
      again = false;
      await occupy(read);
    },
    /** 利用者の操作による反映。実行中なら重ねない。 */
    exclusive: async (action: () => Promise<void>): Promise<void> => {
      if (running) return;
      await occupy(action);
    },
  };
}
