<p><img src="docs/images/logo/lockup-dark.svg" alt="udfkit" height="56"></p>

# udfkit

**DVD-Video** と **Blu-ray** のディスクイメージを、Python だけで書き出すライブラリです。外部プログラムも管理者権限も要らず、標準ライブラリ以外に依存しません。

* **DVD-Video**（`udfkit.dvd`）：DVD プレーヤーや libdvdread（VLC・mpv）が読む UDF 1.02 + ISO 9660 の併用形式（ブリッジ）です。
  * VIDEO_TS のファイルは、IFO ファイルが示す位置に置きます。`genisoimage -dvd-video -udf` と同じ配置です。
  * そのため、genisoimage と同じ大きさ、同じセクタ配置のイメージになります。
* **Blu-ray**（`udfkit.bluray`）：BD-ROM が使う UDF 2.50 です（メタデータパーティション付き）。libbluray（libudfread 経由）が読める形式です。
* **ボリューム名**（`udfkit.info`）：イメージの ISO 9660 と UDF のボリューム名を読みます。
* **チェックサムマニフェスト**（`udfkit.manifest`）：イメージ全体と各ファイルの SHA-256 をイメージの横に書き出し、`udfkit verify` でイメージを読み戻して照合します。

同じファイルと日時からは、毎回まったく同じバイト列のイメージができます。

## なぜ作ったか

Python の ISO ライブラリ pycdlib が書けるのは UDF 2.60 だけです。DVD プレーヤーが前提とするのは UDF 1.02、Blu-ray は 2.50 です。

他の方法には、それぞれ制約があります。

* 古いコマンドラインツール（mkisofs / genisoimage）を使う
* macOS 専用の `hdiutil` を使う
* マウントと管理者権限が要るツール（udftools）を使う

udfkit は Python が動く環境ならどこでも使えます。

## インストール

```sh
pip install udfkit
```

リリースはバージョン番号で決まります。`pyproject.toml`（と `udfkit/__init__.py`）のバージョンがまだタグの無い番号で `main` に入ると、`.github/workflows/release.yml` がテスト・ビルド・タグ付きの GitHub リリース・PyPI 公開（trusted publishing、環境 `pypi`）まで行います。バージョンを上げた PR をマージするだけで済みます。

## 版の番号

1.0.0 の中身は 0.3.4 と同じで、変わったのは番号だけです。[oncemore](https://github.com/kajisho5/oncemore) はこれでディスクイメージを作っています。Python のパッケージと Rust のクレートが書くバイト列は同じです。対象は、この README に書いてある関数、コマンド、`contract/contract.json` です。これからは、それらを使う側が動かなくなる変更と、不具合の修正ではないのに同じ入力から違うバイト列ができる変更のときに、最初の数字を上げます。

## 使い方

```sh
udfkit dvd    path/to/disc  disc.iso --label MY_DISC   # disc/ に VIDEO_TS（と AUDIO_TS・その他のファイル）
udfkit bluray path/to/bd    bd.iso   --label MY_BD     # bd/ に BDMV
udfkit verify disc.iso                               # disc.iso.manifest.json と照合
udfkit info   disc.iso
udfkit contract --json                               # machine-readable contract (AI Video Production OS registry)
```

```python
from udfkit import dvd, bluray

stats = dvd.write_image("disc", "disc.iso", "MY_DISC")
bluray.write_image("bd", "bd.iso", "MY_BD")
```

`dvd.write_image(..., shift=n)` を指定すると、VIDEO_TS の前に空のセクタを `n` 個置きます。2 層ディスクのレイヤーブレークを ECC ブロック（16 セクタ）の境界に合わせるためのものです。

`dvd.write_image(..., ecc=True)`（`udfkit dvd --ecc`）を指定すると、イメージ全体を ECC ブロック（DVD が記録される 16 セクタの単位）の整数倍にします。データの後ろのアンカーが 0〜15 セクタ増えます。指定しなければイメージは genisoimage と同じ大きさで、ふつうは 16 セクタの倍数になりません。

Blu-ray のイメージは、いつも 64 KiB のクラスタ（32 セクタ。Blu-ray が記録される単位）の整数倍です。1 GiB を超えるクリップは、アラインドユニット（6144 バイト）の途中ではなく、ユニットとユニットの間で分けて記録します。

### 日本語のディスク名

ラベルに使えるのは A-Z、0-9、`_` だけです（ISO 9660）。`udf_label=`（`--udf-label`）を指定すると、パソコンに表示される名前を、日本語を含む 1〜32 文字の表示できる文字で付けられます。この名前は UDF の論理ボリューム名とファイルセット名（16 ビットの OSTA CS0）に書き込まれ、macOS・Windows・Linux はこれを表示します。ISO 9660 の名前と UDF の主ボリューム名はラベルのままです。libdvdread（VLC・mpv）は DVD の題名を主ボリューム名から読み、16 ビットの文字の下位バイトしか読まないためです。

```python
dvd.write_image("disc", "disc.iso", "SAKURA_2026", udf_label="さくら幼稚園 発表会")
```

### チェックサムマニフェストと照合

`udfkit dvd` と `udfkit bluray` は、イメージの横に 2 つのファイルを書きます（`--no-manifest` で書きません）。

* `disc.iso.sha256`：イメージの SHA-256。`sha256sum -c disc.iso.sha256`（または `shasum -a 256 -c`）で確かめられる形式です。イメージの名前に改行かバックスラッシュがあるときは、GNU の sha256sum と同じくエスケープします（行の先頭に `\` を付け、名前の中は `\n` と `\\` にします）。
* `disc.iso.manifest.json`：イメージの大きさと SHA-256、各ファイルのパス・先頭セクタ・大きさ・SHA-256。ファイルのハッシュは書き出したイメージから読み戻して求めるので、イメージの中身そのものを表します。

`udfkit verify disc.iso` はイメージをもう一度読んで照合します。変わったバイトは、それを含むファイル名で報告し、終了コードは 1 です。

```
udfkit: /work/disc.iso: /VIDEO_TS/VTS_01_1.VOB does not match the manifest
  write the image again from its source folder, or copy it again
```

どのファイルにも属さない場所（ファイルシステムの構造）の破損は、そう報告します。書き出せないサイドカーや、UTF-8 でない `.sha256` ファイルは、そのファイル名を示す `udfkit:` のエラーになります。`--json` で結果全体を JSON で出し、`--manifest PATH` で別の場所のマニフェストを読みます。Python からは次のとおりです。

```python
from udfkit import dvd, manifest

stats = dvd.write_image("disc", "disc.iso", "MY_DISC")
manifest.write_manifest("disc.iso", stats["extents"])
print(manifest.verify("disc.iso")["bad_files"])     # 壊れていなければ []
```

## テスト

```sh
python -m unittest discover -s tests -t .
```

書き出し処理とは別に作った読み取り処理で、すべての構造を読み戻して確かめます。対象は、記述子のタグ・チェックサム・CRC と、UDF・ISO 9660 のディレクトリです。

次のツールが入っていれば、それを使った確認も行います。

* **isoinfo**：DVD イメージのファイル一覧と取り出し
* **libudfread**（libbluray が使う読み取りライブラリ）：Blu-ray イメージの全ファイルの読み戻しと、4 GiB を超えるクリップの、各エクステントの切れ目の前後の読み戻し
* **ffmpeg + dvdauthor + genisoimage**：本物の VIDEO_TS から作ったイメージが、`genisoimage -dvd-video -udf` と同じ大きさ・同じセクタ配置になること

udfkit は、DVD・Blu-ray オーサリングアプリ [oncemore](https://github.com/kajisho5/oncemore) の一部として作られました。oncemore では、変更のたびにイメージを libdvdnav と libbluray で再生して確かめています。

## Rust 版

`rust/` には、Rust で書いた udfkit のもう一つの実装があります（標準ライブラリだけで、外部のクレートは使いません）。`udfkit` コマンドのコマンド・オプション・出力・終了コード・契約は Python 版と同じです。`tests/test_rust_parity.py` が同じ入力で両方のコマンドを動かし、イメージ・マニフェスト・出力をすべてバイト単位で比べて、Python 版と同じバイトを書くことを確かめています（cargo が入っていないときだけ飛ばします）。どちらかが書くバイトを直すときは、同じ変更で Python 版を先に、続けて Rust 版を直し、両方を同じに保ちます。一方で見つけた誤りは、もう一方に写さずに直します。

```sh
cargo build --release --manifest-path rust/Cargo.toml   # rust/target/release/udfkit
cargo test --manifest-path rust/Cargo.toml
```

現在時刻の代わりに決まった日時を書き込むには、`UDFKIT_DATE` に ISO 8601 の日時（例：`2026-10-10T14:04:59+00:00`）を設定します。Python の API では同じ日時を `date=` で渡せます。

PyPI に公開しているのも、oncemore が使っているのも、これまでどおり Python のパッケージです。Rust 版はまだ公開していません。

## 支援する

udfkit は無料で、これからも無料です。役に立ったら [GitHub Sponsors](https://github.com/sponsors/kajisho5)（このリポジトリ上部の **Sponsor** ボタン）から開発を支援できます。不具合の報告も同じくらい助かります：[Issues](https://github.com/kajisho5/udfkit/issues)。

ロゴ・色・文章の決まりは [docs/DESIGN.md](docs/DESIGN.md)（英語）にあります。

## ライセンス

Apache License 2.0（[LICENSE](LICENSE) と [NOTICE](NOTICE) を参照）。
