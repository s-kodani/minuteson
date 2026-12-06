// Browser fixture only: a synthetic backend that follows the Rust tag rules
// (crates/mon-storage/src/storage/meeting_tags.rs). No real meetings are touched.
const MAX_NAME = 20, MAX_PER_MEETING = 20, MAX_TOTAL = 500;
const keyOf = name => name.trim().normalize("NFKC").toLowerCase();

export function createTagBackend(hasMeeting) {
  const tags = new Map(); // key -> display name
  const links = new Map(); // meetingId -> Set(key)
  const backend = {
    failure: "",
    calls: [],
    seed(values) {
      tags.clear(); links.clear();
      for (const [meetingId, names] of Object.entries(values)) for (const name of names) {
        const key = keyOf(name);
        if (!tags.has(key)) tags.set(key, name.trim());
        if (!links.has(meetingId)) links.set(meetingId, new Set());
        links.get(meetingId).add(key);
      }
    },
    snapshot() {
      const byMeeting = {}, counts = new Map();
      for (const [meetingId, keys] of links) {
        if (!keys.size) continue;
        byMeeting[meetingId] = [...keys].sort().map(key => tags.get(key));
        for (const key of keys) counts.set(key, (counts.get(key) ?? 0) + 1);
      }
      return { byMeeting, registry: [...counts].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)).map(([key, count]) => ({ name: tags.get(key), count })) };
    },
    check(raw) {
      const name = String(raw).trim();
      if (!name) throw Error("タグ名を入力してください");
      if ([...name].length > MAX_NAME) throw Error(`タグ名は${MAX_NAME}文字以内で入力してください`);
      if (/\p{Cc}/u.test(name)) throw Error("タグ名に使えない文字が含まれています");
      return { name, key: keyOf(name) };
    },
    change(command, meetingId, raw) {
      backend.calls.push({ command, meetingId, name: raw });
      const { name, key } = backend.check(raw);
      if (backend.failure) throw Error(backend.failure);
      if (!hasMeeting(meetingId)) throw Error("会議が見つかりません");
      const keys = links.get(meetingId) ?? new Set();
      if (command === "add_meeting_tag") {
        if (!keys.has(key)) {
          if (keys.size >= MAX_PER_MEETING) throw Error(`1つの会議に付けられるタグは${MAX_PER_MEETING}個までです`);
          if (!tags.has(key)) {
            if (tags.size >= MAX_TOTAL) throw Error(`登録できるタグは${MAX_TOTAL}種類までです。使っていないタグを外してから追加してください`);
            tags.set(key, name);
          }
          keys.add(key); links.set(meetingId, keys);
        }
      } else {
        keys.delete(key);
        for (const used of [...tags.keys()]) if (![...links.values()].some(set => set.has(used))) tags.delete(used);
      }
      return backend.snapshot();
    },
  };
  return backend;
}
