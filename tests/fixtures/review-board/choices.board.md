# Review Board

## 設計判断

### Ticked choice only <!-- rb-id: R-001 -->
- item_type: decision
- recommended: A: keep
- priority: high

- [x] A: keep
- [ ] B: replace

- [ ] 確認済み

メモ:

### A choice that starts like the box <!-- rb-id: R-002 -->
- item_type: decision
- recommended: 確認済みの場合は A
- provisional: true

- [ ] 確認済みの場合は A
- [ ] それ以外は B

- [ ] 確認済み

メモ:

### Boxes that do not count <!-- rb-id: R-003 -->
- item_type: decision

- [ ] A
  - [x] A1 nested
* [x] star
+ [x] plus
1. [x] numbered

- [ ] 確認済み

メモ:

### Done criteria block <!-- rb-id: R-004 -->
- item_type: decision

**Done criteria** (1/2 checked)
- [x] built
- [ ] tested

- [ ] A
- [ ] B

- [ ] 確認済み

メモ:

### Ambiguous recommendation <!-- rb-id: R-005 -->
- item_type: decision
- recommended: Option
- provisional: TRUE

- [x] Option one
- [ ] Option two

- [ ] 確認済み

メモ:

### Other choice picked <!-- rb-id: R-006 -->
- item_type: decision
- recommended: One
- provisional: false

- [ ] One (recommended)
- [x] Two
- [x]

- [ ] 確認済み

メモ:

### Not a decision <!-- rb-id: R-007 -->
- task_id: t9

**Done criteria** (1/1 checked)
- [x] shipped

- [x] a plain task

- [ ] 確認済み

メモ:

### Recommendation without a tick <!-- rb-id: R-008 -->
- item_type: decision
- recommended: B
- provisional: true

- [ ] A
- [ ] B

- [ ] 確認済み

メモ:
