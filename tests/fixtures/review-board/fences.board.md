# Review Board

## 設計判断

### Fenced heading <!-- rb-id: R-001 -->
- date: 2026-11-17

```md
### Not an item <!-- rb-id: R-900 -->
## Not a category
# Not a title
![no](fenced.png)
- [x] 確認済み
メモ: not the memo
```

~~~~
~~~
### still fenced
~~~~

#### A level 4 heading stays in the body

    ### indented code is not a heading

- [ ] 確認済み

メモ:

   ### Three leading spaces <!-- rb-id: R-002 -->
- date: 2026-11-18

````
```
- [x] 確認済み
````

- [ ] 確認済み

メモ: after the fences

### Memo with a fence <!-- rb-id: R-003 -->

- [ ] 確認済み

メモ: see
```
### inside the memo fence
```
done
