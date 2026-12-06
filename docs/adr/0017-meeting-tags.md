---
type: "ADR"
title: "ADR 0017 会議のタグの保存とバックアップ形式 10"
description: "タグを tags と meeting_tags の2テーブルへ保存し、使われないタグを同じトランザクションで消し、DB を schema 44、バックアップを format 10 へ上げる。"
tags: ["storage", "backup", "migration", "tags"]
status: "stable"
sources:
  - resource: "https://github.com/s-kodani/minuteson/blob/d46acb6a274793338c6a8e91d658a157596845d1/crates/mon-storage/src/schema.sql"
  - resource: "https://github.com/s-kodani/minuteson/blob/d46acb6a274793338c6a8e91d658a157596845d1/crates/mon-storage/src/storage/schema_43.rs"
  - resource: "https://github.com/s-kodani/minuteson/blob/d46acb6a274793338c6a8e91d658a157596845d1/crates/mon-storage/src/storage/backup/archive.rs"
  - resource: "https://github.com/s-kodani/minuteson/blob/d46acb6a274793338c6a8e91d658a157596845d1/crates/mon-storage/src/storage/deletion/database.rs"
---

# ADR 0017 会議のタグの保存とバックアップ形式 10

2026-12-06 の Issue #342 で、会議にタグを付けて一覧と詳細に表示し、一覧でタグによって絞り込めるようにしました。

## 背景

会議が増えると、種類やプロジェクトごとに探しにくくなります。タグは会議のデータなので、バックアップと復元に含め、会議を削除したときは関連も消す必要があります。会議 DB は既知のチェックサムと構造を固定して照合しているため、表を足すときは版を上げて専用の移行を持ちます。

## 決定

- **2テーブル**：`tags(tag_key, name, created_at)` が表示用の綴りを1つだけ持ち、`meeting_tags(meeting_id, tag_key, created_at)` が関連を持ちます。将来、タグに色などを持たせられます。
- **同じタグ**：名前を NFKC に正規化して小文字にしたものを `tag_key` とします。正規化は ICU の `icu_normalizer` を使い、全角・半角と大文字・小文字だけが違う名前を同じタグにします。検査と正規化は Rust 側が正本で、画面は入力の案内に使います。
- **名前と上限**：前後の空白を取り除いて1～20文字（コードポイント）。1会議20個、全体500種類を上限にします。上限は、バックアップの大きさと画面の過大な表示を防ぐためです。
- **使われないタグの削除**：選択肢は付いている会議の数から求めます。付いている会議が0件になった `tags` の行は、外したとき、会議を削除したとき、追加復元の失敗を戻したときに、同じトランザクションで削除します。孤立した行を残さず、専用の整理処理を持ちません。
- **会議の削除**：`meeting_tags` は `ON DELETE CASCADE` で会議の行と同時に消えます。削除範囲の表の一覧と確認済みの同意の内容は変えません。確認済みの同意と、旧版が作った削除の記録との互換を保つためです。
- **IPC**：`Meeting` の公開型は変えず、`list_meeting_tags`・`add_meeting_tag`・`remove_meeting_tag` を足します。付け外しは何度呼んでも同じ結果になり、更新後の一覧を返します。会議の版番号は変えず、名前変更や削除との競合を起こしません。
- **schema 44**：2テーブルと索引を、schema 43 の検証後に同じトランザクションで作成します。schema 43 の定義は現行の SQL からタグの定義を除いたものとして再現し、LF／CRLF の固定チェックサムで照合します。schema 43 の画像は、削除履歴の確認でも読み取り専用の旧形式として受け入れます。
- **バックアップ format 10**：会議ごとにタグ名の並びを保存します。format 9（schema 43）と format 8 は読み方を変えず、タグなしで復元します。format 8・9 の内容にタグがあれば不正として拒否します。復元では、名前・個数・重複を検査し、既存の同じタグには既存の綴りを使い、種類の上限を超えるときは復元の全体を戻します。

## 理由

タグ専用の表を持つと、後から属性を足せます。タグを会議の行や JSON に持たせると、使われていないタグの検出や名前の一貫性、削除時の整理が難しくなります。関連を削除範囲の一覧へ加えると、確認済みの同意の形が変わり、既存の削除記録との照合が崩れます。連鎖削除と、同じトランザクション内の未使用タグの削除で、削除の安全性を保ちます。

## 影響

新しい版のバックアップを旧版のアプリで開くことは保証しません。旧版のバックアップは新版で復元できます。タグの名前変更・削除・色の画面は作りません。将来足す場合は、新しい版と ADR を追加します。

## 参照元

- [保存とバックアップと復旧](../spec/storage.md#会議のタグ)
- [画面と操作](../spec/screens.md#会議のタグ)
- [データモデル](../spec/data-model.md)
