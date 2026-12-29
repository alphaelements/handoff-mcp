# Review Board

> Items awaiting the user's review.

## 設計判断

### Login UI redesign <!-- rb-id: R-001 -->
- priority: high
- assignee: alice
- date: 2026-11-17
- task_id: t5
- doc_id: doc-login
- expected_image: golden/login.png
- actual_image: captures/login.png
- diff_image: diffs/login.png
- similarity_pct: 95.5
- threshold: 98

Need to verify the button alignment.

![screenshot](captures/login.png)

- [x] 確認済み

メモ: Looks good after fix

### API endpoint naming <!-- rb-id: R-002 -->
- item_type: confirmation
- priority: medium
- date: 2026-11-16

Should we use kebab-case or camelCase?

- [ ] 確認済み

メモ:

## 実装確認

## テスト確認

### Performance benchmark <!-- rb-id: R-003 -->
- priority: low
- date: 2026-11-13

Latency should be under 100ms.

- [X] 確認済み

メモ:
