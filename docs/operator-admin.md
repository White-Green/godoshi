# 運営管理画面

`https://godoshi.white-green.net/admin` からプロジェクトの作成と管理者の割り当てを行います。
既存の `/{project}/admin` は引き続きDiscord認証によるプロジェクト別の管理画面です。
運営管理ルートと衝突する `admin` はプロジェクト名として予約します。`auth`・`upload` と同様、新規作成できません。
旧URLの `/~admin` は管理ルートとして使用しません。

デプロイ前に既存データに `admin` という名前のプロジェクトがないことを確認してください。
既存の `admin` プロジェクトは `/admin/` で利用できなくなり、エンコードしたURLからのアクセスも拒否します。
この変更で既存のDBデータを削除・改名することはありません。

## 本番で有効にする手順

このPRはAccess Application・Policy・Workerの本番設定を変更しません。管理画面は以下の設定が揃うまで403を返します。

1. Cloudflare Zero Trustで、このサイト専用のSelf-hosted Access Applicationを作成します。
   対象は `godoshi.white-green.net/admin` と `godoshi.white-green.net/admin/*` の両方です。
   ワイルドカードだけで親パスが保護されるとは扱わず、末尾スラッシュ付きも確認します。
   以前の `/~admin` 用Applicationを設定済みの場合は、対象パスを `/admin` と `/admin/*` に変更します。
2. 本人のメールアドレス1件だけを許可するAllow Policyを設定し、既存のメール認証方式を使用します。
   EveryoneやBypassのPolicyを追加しないでください。他のAccess ApplicationのAUDは流用しません。
3. 本番Workerに以下を設定します。デプロイで消えないよう、この構成ではWranglerのsecretを利用できます。
   値そのものはリポジトリやPRに記載しません。

   ```sh
   npx wrangler secret put ADMIN_EMAIL
   npx wrangler secret put CLOUDFLARE_ACCESS_TEAM_DOMAIN
   npx wrangler secret put CLOUDFLARE_ACCESS_AUD
   ```

   | 設定 | 内容 |
   | --- | --- |
   | `ADMIN_EMAIL` | Allow Policyに設定した本人のメールアドレス1件 |
   | `CLOUDFLARE_ACCESS_TEAM_DOMAIN` | `https://<team>.cloudflareaccess.com`（HTTPS必須） |
   | `CLOUDFLARE_ACCESS_AUD` | godoshi専用ApplicationのAudienceタグ |
   | `BASE_URL` | 既存の `https://godoshi.white-green.net`。運営管理はこのoriginだけで動作 |

4. 通常のデプロイ手順を実行します。追加のDB migrationはありません。
   `workers_dev` とVersion preview URLは無効、管理パスは `assets.run_worker_first` の対象です。
   管理HTML・データはWorkerが認証後に生成します。静的Assetsに管理データを置かないでください。
5. 本人のログインで一覧表示→作成→管理者追加→既存メンバーの権限付与・解除を確認します。
   追加時はDiscordの表示名ではなくユーザー名を入力します。既存メンバーは一覧から権限を変更します。
   最後の管理者を解除しても、本人がこの運営画面から再割り当てできます。

## 認証・更新の境界

- Workerは `Cf-Access-Jwt-Assertion` のRS256署名を設定済みチームのJWKSで検証し、issuer・AUD・有効期限・nbf・本人メールを照合します。
  メールヘッダーだけでは認証できません。任意の補助メールヘッダーがある場合はJWTのメールとの一致も必須です。
- 公開鍵は認証要求ごとに取得します。鍵のローテーションに追従し、取得失敗・設定不足時もアクセスを許可しません。
  アプリ内の鍵キャッシュはありません。
- 全更新はPOSTで、同一OriginとAccessセッションに結び付けたCSRFトークンを検証します。
  Accessセッションの更新後に送信が拒否された場合は、画面を再読み込みしてください。
- 応答は `Cache-Control: no-store`、フレーム埋め込み禁止。JWTやCSRFトークンをアプリのログに出しません。
- 管理者の付与・解除はDBでADMINビットだけを変更し、寄稿者・レビュワー権限を維持します。
  プロジェクトの作成は一意制約と競合処理により重複を防ぎます。
- 運営画面の操作に監査ログは追加しません。プロジェクトの削除・改名、多人数の運営者権限管理も対象外です。

## 検証

`npm run preview` の読み取り専用サンプルでも `http://localhost:8787/admin` と
`/admin/projects/1` からレイアウトを確認できます。実データ・本番認証は使わず、書き込みはできません。

```sh
cargo test --locked
cargo clippy --locked --all-targets --tests -- -D warnings
cargo fmt --check
taplo fmt --check
npm run test:worker
cargo build --locked --target wasm32-unknown-unknown
```

ネイティブテストは実際に署名したRSA JWTで成功・拒否、CSRF、ホスト、ルーティング、画面からの更新を検証します。
`tests/fixtures/access-test-vectors.json` は公開鍵と署名済み検証データだけを含み、秘密鍵は含みません。
`node tests/generate-access-vectors.mjs` で再生成できます。生成用の秘密鍵はメモリ内だけで使用して破棄します。
これらのトークンはCloudflareが発行したものではなく、テスト用の公開鍵を使う検証内でのみ有効です。
WorkerテストではMiniflareのD1を使い、同時作成・一意性・権限保持・プロジェクト間の分離を検証します。
さらにWorkerのHTTP入口を通し、RSA署名・ホスト・CSRF・作成・管理者変更を確認します。

本番での受入確認には以下も含めてください。ローカルのAxum/Miniflare試験だけでは、Cloudflareエッジの設定を検証できません。

| 条件 | 期待結果 |
| --- | --- |
| 未ログイン・別メールで親パス、末尾 `/`、配下を開く | Accessで認証要求または拒否。管理データは返らない |
| 偽造JWT、別ApplicationのJWT、メールヘッダーだけで直接要求 | Workerで403。DB変更なし |
| `/%61dmin`、`/a%64min`、二重エンコード、エンコードした区切り文字、連続スラッシュ、`.`・`..` | 正規化後に管理ルートへ到達した場合も同じ認証が必須。それ以外は拒否または404 |
| 別ホスト・workers.dev・Version URL | 公開無効、またはWorkerで403 |
| 別OriginまたはOriginなしのPOST、CSRFトークンの欠落・偽造・別セッション | 更新拒否。DB変更なし |
| 本人による管理者付与・解除、同名プロジェクトの再送信 | 他権限・他プロジェクトは維持。同名は409で拒否 |

参考: [CloudflareのJWT検証](https://developers.cloudflare.com/cloudflare-one/access-controls/applications/http-apps/authorization-cookie/validating-json/)、
[Accessのパス保護](https://developers.cloudflare.com/cloudflare-one/access-controls/policies/app-paths/)、
[Static AssetsのWorker優先設定](https://developers.cloudflare.com/workers/static-assets/binding/)。
