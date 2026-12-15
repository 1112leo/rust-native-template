# Rust Native Template

Rust 기반의 경량 네이티브 데스크톱 앱 개발 템플릿입니다. Windows x64와 macOS ARM64를 지원 대상으로 합니다.

## 주요 기능

| 기능 | 설명 |
| --- | --- |
| 네이티브 GUI | Win32·AppKit 기반 UI, 라이트·다크 모드, 둥근 버튼, DPI 및 창 크기 대응 |
| UI 미리보기 | 선택 기능: 디버그 모드에서 실제 서비스 실행 없이 화면 확인 |
| 프로세스 관리 | 중복 실행 방지, 창 종료 시 작업 및 자원 정리 |
| 설정 관리 | JSON 설정 저장, 기존 키 보존, 손상된 설정 파일 덮어쓰기 방지 |
| 자동 업데이트 | 서명 검증, 다운로드, 설치, 재시작, 실패 시 롤백 및 복구 |
| 배포 패키징 | Windows 단일 EXE, macOS ZIP·DMG 생성 |
| 배포 보안 | Ed25519 릴리스 서명 및 플랫폼별 게시자 검증 |

상주 서비스와 자동 시작 기능을 사용하지 않으며, 업데이트 확인은 수동 또는 앱 시작 시 1회 실행하도록 구성할 수 있습니다.

## 모듈

`core` — 설정 관리  
`lifecycle` — 프로세스 수명주기  
`desktop` — 네이티브 GUI  
`update` — 업데이트 엔진  
`updater` — 업데이트 작업 프로세스  
`packaging` — 배포 패키징

## 빌드 및 검증

Rust 1.89 이상과 플랫폼별 C 컴파일러(MSVC 또는 Xcode Command Line Tools)가 필요합니다. GitHub Actions 없이 각 플랫폼에서 로컬로 빌드합니다.

```sh
cargo metadata --locked --no-deps --format-version 1
cargo test --locked --workspace --all-features
cargo build --locked --workspace --release
```

UI 미리보기(디버그 전용, `light`, `dark`, `system`):

```sh
cargo run --locked -p native-app-desktop --features ui-preview -- --ui-preview dark
```

## 배포

Windows x64:

```powershell
powershell -File packaging/windows/package.ps1
```

macOS ARM64:

```sh
bash packaging/macos/package.sh
bash packaging/macos/dmg.sh dist/Native-macos-arm64.zip dist/Native-macos-arm64.dmg
```

결과물은 `dist/`에 생성됩니다. DMG는 선택적인 수동 설치용 패키지이며, 자동 업데이트에는 ZIP을 사용합니다. DMG 생성에는 Swift와 Python 3(venv·pip)가 필요하며, Python은 앱 실행에 필요하지 않습니다.

## 빌드 환경 변수

| 변수 | 설명 |
| --- | --- |
| `NATIVE_APP_DATA_NAME` | 앱별 고유 데이터 디렉터리 이름(단일 경로 구성 요소) |
| `NATIVE_WINDOWS_ICON` / `NATIVE_MACOS_ICON` | ICO / ICNS 파일 경로 |
| `NATIVE_MACOS_SIGN_IDENTITY` | macOS 서명 ID(기본값: ad-hoc) |
| `NATIVE_RELEASE_ROOT` | GitHub Releases 주소 |
| `NATIVE_UPDATE_PUBLIC_KEY` | Ed25519 공개 키(64자리 16진수) |
| `NATIVE_UPDATE_ON_LAUNCH` | `1`이면 시작 시 업데이트 확인(기본 비활성화) |
| `NATIVE_UPDATE_TRUST` | `publisher`(기본값) 또는 `manifest` |
| `NATIVE_WINDOWS_SIGNER_THUMBPRINT` / `NATIVE_MACOS_TEAM_ID` | 플랫폼별 신뢰 게시자 식별자 |

## 업데이트 배포

앱별 고유 번들 ID, 데이터 이름, 배포 주소 및 서명 키를 설정합니다. 배포 파일에 플랫폼 서명을 적용한 후 릴리스 메타데이터를 생성합니다.

```sh
cargo run --locked -p native-app-update --bin native-sign-release -- VERSION dist/Native-windows-x64.exe dist/Native-macos-arm64.zip NEW_METADATA_DIR < YOUR_PRIVATE_RAW_SEED_FILE
```

위 명령은 표준 입력 리디렉션을 지원하는 셸에서 실행합니다. 개인 키는 32바이트 원시 시드 파일로 보관하고 저장소에 커밋하지 않습니다. 출력된 공개 키와 빌드 설정을 대조한 뒤 EXE·ZIP·manifest.json·manifest.sig를 안정 버전 `vVERSION` 릴리스에 업로드합니다.

기본 게시자 검증 정책은 플랫폼 서명과 지정된 게시자 식별자를 요구합니다. `manifest` 정책은 서명된 매니페스트를 신뢰하는 별도 선택지입니다. macOS 패키징 스크립트는 공증을 수행하지 않습니다.
