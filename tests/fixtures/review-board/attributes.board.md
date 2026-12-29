# Review Board

### Before any category <!-- rb-id: R-001 -->
- my-key: kept
- priority:
- priority: low
- similarity_pct: high
- threshold: 99

![a](shots/a.png "A title")
![b](<shots/b c.png>) and ![c](shots/c.png) ![dup](shots/a.png)
![remote](https://example.com/x.png) ![abs](/etc/passwd) ![data](data:image/png;base64,AAAA)
![has [brackets]](skipped.png)

- [ ] 確認済み

メモ:

## 属性

### Blank line before attributes <!-- rb-id: R-002 -->

- priority: high
- assignee: nobody

- [ ] 確認済み

メモ:

### Typed by hand
- priority: high

No id.

### Odd id <!-- rb-id: banana -->

###NotAHeading

### Comment in the title <!-- draft --> <!-- rb-id: R-003 -->
- assignee: a: b
- date :  2026-11-20  
- unknown key: ends the attributes
- task_id: t1

- [ ] 確認済み

メモ:

## 　全角の空白　

### 　Trimmed title　 <!--  rb-id:  R-004  -->
- priority: 　medium　
