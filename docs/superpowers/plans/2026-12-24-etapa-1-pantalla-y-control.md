# NX Assistance, etapa 1: pantalla y control con código. Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Un técnico ve y controla la PC de un cliente que le dicta un código y acepta, con cifrado de extremo a extremo y retraso medido.

**Architecture:** La PC del cliente captura con Desktop Duplication, codifica H.264 con Media Foundation y envía con `str0m`. El técnico recibe con el WebRTC de WebView2. El servidor solo presenta a las dos PC; un PAKE con la parte secreta del código autentica toda la negociación, incluidas las huellas DTLS.

**Tech Stack:** Rust 1.97, Tauri 2, TypeScript con Vite y Vitest, `str0m` 0.26, `turn` 0.17, `spake2` 0.4, `windows` 0.101, Axum 0.8, `coturn`.

**Spec:** `docs/superpowers/specs/2026-12-24-nx-assistance-design.md`

## Global Constraints

- Windows 10 22H2 y Windows 11, 64 bits. Target `x86_64-pc-windows-msvc`.
- Textos de interfaz en español, en `src/i18n/es.json` de cada app; ninguno escrito dentro de componentes.
- Código de 12 dígitos: 4 de identificador y 8 secretos. **Los 8 secretos nunca salen de la PC**: ni en mensajes, ni en registros, ni en errores.
- El código vence a los 10 minutos, sirve una vez y se anula tras 3 intentos fallidos.
- Si falla una comprobación de seguridad se cierra la conexión. No existe "continuar igual".
- Las teclas, el portapapeles y las imágenes nunca se escriben en registros.
- Nunca hay más de una imagen esperando para codificar o enviar.
- Dependencias solo con licencias MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0, CC0-1.0 o MPL-2.0, comprobadas con `cargo deny`. Nada de RustDesk.
- Solo se ofrecen los permisos ver y controlar. Solo monitor principal. La build muestra "Versión de prueba: no usar con clientes".
- Las pruebas que necesitan pantalla o placa llevan `#[ignore = "hardware"]` y se corren con `-- --ignored`.

## Review Focus

1. El técnico pega o escribe el código con espacios o guiones (`4821 9035-1167`): se acepta igual. → Tarea 7
2. La PC del cliente usa escala de 125 % o 150 %: el clic cae donde el técnico apunta. → Tarea 9
3. El técnico escribe `ñ`, `@` o una tilde: aparece lo mismo que si se pulsaran esas teclas en la PC del cliente. → Tarea 9
4. El código vence con la sesión ya aceptada: la sesión sigue. → Tarea 8
5. El cliente cierra la app o suspende la PC con teclas pulsadas: se sueltan y el técnico ve que la sesión terminó. → Tareas 9 y 13

## Estructura

```
Cargo.toml, deny.toml, rust-toolchain.toml, .gitignore
crates/protocol/   mensajes, límites y versión
crates/trust/      código, PAKE y mensajes firmados
crates/media/      captura, conversión, codificación y calidad
crates/transport/  str0m, relé y red simulada
crates/input/      mouse y teclado
crates/agent/      sesión del cliente: une todo lo anterior
crates/server/     encuentro entre las PC
apps/client/       Tauri del cliente
apps/technician/   Tauri del técnico
tools/latency-probe/
deploy/            configuración de coturn y del servidor
```

---

### Task 1: Proyecto y mensajes

**Files:** Create: archivos raíz, `crates/protocol/src/{lib,signal,channel}.rs`; Test: `crates/protocol/tests/messages.rs`

**Interfaces — Produces:**

```rust
pub const PROTOCOL_VERSION: u16 = 1;
pub const MAX_SIGNAL_BYTES: usize = 64 * 1024;
pub const MAX_CHANNEL_BYTES: usize = 16 * 1024;

pub enum ToServer {
    HostRegister { version: u16 },
    TechJoin { version: u16, token: String, session_id: String },
    Relay { payload: Vec<u8> },
    Resume { resume_token: String },
    Leave,
}
pub enum FromServer {
    Registered { session_id: String, expires_in_s: u32, resume_token: String },
    Joined { resume_token: String, ice: Vec<IceServer> },
    PeerJoined { technician: String, ice: Vec<IceServer> },
    Relay { payload: Vec<u8> },
    PeerLeft,
    Error { code: ErrorCode },
}
pub enum ErrorCode { BadCode, Expired, Busy, RateLimited, Unauthorized, Version, Malformed }
pub struct IceServer { pub urls: Vec<String>, pub username: String, pub credential: String }

pub enum InputEvent {
    MouseMove { x: u16, y: u16 },               // 0..=65535 sobre el monitor
    MouseButton { button: u8, down: bool },     // 0 izq, 1 medio, 2 der, 3 y 4 laterales
    Wheel { dx: i16, dy: i16 },
    Key { scancode: u16, extended: bool, down: bool },
    ReleaseAll,
}
pub enum ControlMessage {
    Cursor { x: u16, y: u16, visible: bool, shape_id: u32 },
    CursorShape { id: u32, w: u16, h: u16, hot_x: u16, hot_y: u16, rgba: Vec<u8> },
    ScreenProtected(bool),
    Stats { fps: u8, hardware: bool, relayed: bool },
    End { reason: EndReason },
}
pub enum EndReason { ClientFinished, TechnicianFinished, Rejected, ConnectionLost, Security }

pub fn decode_signal<T: DeserializeOwned>(b: &[u8]) -> Result<T, DecodeError>;
pub fn decode_channel<T: DeserializeOwned>(b: &[u8]) -> Result<T, DecodeError>;
pub fn encode<T: Serialize>(v: &T) -> Vec<u8>;
```

Formato: JSON con campo `type` en camelCase; `Vec<u8>` en base64. Las formas de cursor se limitan a 48×48 para respetar `MAX_CHANNEL_BYTES`.

- [ ] **Paso 1:** `git init`, workspace y crate vacío. `.gitignore` cubre `target`, `node_modules`, `dist`, `*.pem` y `.env*`. Instalar `cargo-deny`.
- [ ] **Paso 2: Pruebas que fallan**

```rust
#[test] fn round_trips_every_variant()      // decode(encode(v)) == v para cada variante
#[test] fn rejects_oversized() { assert!(matches!(decode_channel::<InputEvent>(&vec![b' '; MAX_CHANNEL_BYTES + 1]), Err(DecodeError::TooLarge))); }
#[test] fn largest_cursor_fits() { assert!(encode(&cursor_shape(48, 48)).len() <= MAX_CHANNEL_BYTES); }
proptest! { #[test] fn random_bytes_never_panic(b in vec(any::<u8>(), 0..4096)) { let _ = decode_signal::<ToServer>(&b); let _ = decode_channel::<InputEvent>(&b); } }
```

- [ ] **Paso 3:** `cargo test -p nx-protocol` → FAIL por tipos ausentes.
- [ ] **Paso 4:** Implementar las interfaces con `serde`.
- [ ] **Paso 5:** `cargo test -p nx-protocol`, `cargo clippy --workspace --all-targets -- -D warnings` y `cargo deny check licenses` → PASS.
- [ ] **Paso 6:** Commit `feat: proyecto y mensajes del protocolo`.

### Task 2: Captura

**Files:** Create: `crates/media/src/{lib,gpu,capture,convert,slot}.rs`; Test: `crates/media/tests/{slot,capture}.rs`

**Interfaces — Produces:**

```rust
pub struct Gpu { /* dispositivo y contexto D3D11 del adaptador del monitor principal */ }
impl Gpu { pub fn primary() -> Result<Gpu, MediaError>; }
pub struct Frame { pub texture: ID3D11Texture2D, pub width: u32, pub height: u32, pub captured_at: Instant }
pub enum CaptureEvent { Frame(Frame), Cursor(ControlMessage), Protected(bool), Resized { width: u32, height: u32 }, Idle }
pub struct Capturer;
impl Capturer { pub fn new(gpu: &Gpu) -> Result<Self, MediaError>; pub fn next(&mut self, timeout: Duration) -> Result<CaptureEvent, MediaError>; }
pub struct Converter;  // BGRA a NV12 con el procesador de video, escala incluida
impl Converter { pub fn convert(&mut self, f: &Frame, out_w: u32, out_h: u32) -> Result<Frame, MediaError>; }
pub struct LatestSlot<T>;  // capacidad 1
impl<T> LatestSlot<T> { pub fn put(&self, v: T) -> Option<T>; pub fn take(&self, timeout: Duration) -> Option<T>; }
```

- [ ] **Paso 1: Pruebas que fallan**

```rust
#[test] fn slot_keeps_only_newest() { let s = LatestSlot::new(); s.put(1); assert_eq!(s.put(2), Some(1)); assert_eq!(s.take(ms(0)), Some(2)); assert_eq!(s.take(ms(0)), None); }
#[test] #[ignore = "hardware"] fn captures_primary_monitor()   // una ventana de prueba cambia de color; llega un Frame con el tamaño físico del monitor en < 1 s
#[test] #[ignore = "hardware"] fn converts_to_even_nv12()      // salida de 1365x767 se redondea a 1364x766, formato NV12
```

- [ ] **Paso 2:** `cargo test -p nx-media -- --include-ignored` → FAIL.
- [ ] **Paso 3:** Implementar. `DXGI_ERROR_ACCESS_LOST` recrea la duplicación. Si la recreación da `E_ACCESSDENIED`, emitir `Protected(true)` y reintentar cada 200 ms; al recuperarse, `Protected(false)`. El proceso se declara Per-Monitor DPI Aware V2.
- [ ] **Paso 4:** Repetir → PASS. A mano: abrir una ventana de autorización de Windows y comprobar `Protected(true)`, luego `Protected(false)`.
- [ ] **Paso 5:** Commit `feat: captura del monitor principal`.

### Task 3: Codificación H.264

**Files:** Create: `crates/media/src/encode.rs`; Test: `crates/media/tests/encode.rs`

**Interfaces — Consumes:** `Gpu`, `Frame`. **Produces:**

```rust
pub struct EncoderConfig { pub width: u32, pub height: u32, pub fps: u32, pub bitrate_bps: u32 }
pub struct EncodedFrame { pub annex_b: Vec<u8>, pub keyframe: bool, pub captured_at: Instant }
pub enum EncoderKind { Hardware, Software }
pub struct Encoder;
impl Encoder {
    pub fn new(gpu: &Gpu, cfg: EncoderConfig, prefer: EncoderKind) -> Result<Self, MediaError>;
    pub fn kind(&self) -> EncoderKind;
    pub fn encode(&mut self, nv12: &Frame, force_keyframe: bool) -> Result<Option<EncodedFrame>, MediaError>;
    pub fn set_bitrate(&mut self, bps: u32) -> Result<(), MediaError>;
}
```

- [ ] **Paso 1: Pruebas que fallan** (todas `hardware`; las tres primeras, para `Hardware` y `Software`)

```rust
fn first_frame_is_keyframe_with_sps_pps()   // contiene NAL 7, 8 y 5
fn no_frame_is_held_back()                  // 60 entradas producen 60 salidas, cada una antes de la entrada siguiente
fn forced_keyframe_is_immediate()           // la salida de esa misma entrada tiene keyframe == true
fn falls_back_to_software()                 // si falla la creación por hardware, kind() == Software y sigue codificando
fn hardware_encode_p95_under_one_frame_at_60_fps()   // 1080p, 300 imágenes, en release; informa además si cumple la meta de 12 ms (medido: 11,7 a 12,1 ms, no estable)
```

- [ ] **Paso 2:** `cargo test -p nx-media --test encode -- --ignored` → FAIL.
- [ ] **Paso 3:** Implementar con el codificador MFT de Media Foundation: perfil Constrained Baseline, `AVLowLatencyMode` activo, CBR por hardware y compresión elegida imagen a imagen por software (`rate.rs`), sin imágenes B, keyframe solo al empezar, a pedido o al sustituir el codificador.
- [ ] **Paso 4:** Repetir → PASS.
- [ ] **Paso 5:** Commit `feat: codificación H.264 de baja latencia`.

### Task 4: Transporte del cliente

**Files:** Create: `crates/transport/src/{lib,host,socket,impair}.rs`; Test: `crates/transport/tests/host.rs`

**Interfaces — Consumes:** `EncodedFrame`, `IceServer`. **Produces:**

```rust
pub enum Channel { Pointer, Input, Control }   // etiquetas "pointer", "input", "control"
pub enum HostEvent { Connected { relayed: bool }, Disconnected, KeyframeRequested, Bandwidth(u32), Data(Channel, Vec<u8>) }
pub struct HostPeer;
impl HostPeer {
    pub async fn accept(offer_sdp: &str, ice: &[IceServer], net: Impairment) -> Result<(HostPeer, String /* answer */), TransportError>;
    pub fn send_video(&self, f: EncodedFrame);          // usa LatestSlot
    pub fn send(&self, ch: Channel, data: Vec<u8>) -> Result<(), TransportError>;
    pub async fn next_event(&mut self) -> Option<HostEvent>;
    pub async fn close(self);
}
#[derive(Default)] pub struct Impairment { pub delay_ms: u32, pub loss_pct: f32, pub rate_bps: Option<u32> }
```

El técnico siempre crea la oferta: video `recvonly` y los tres canales. `pointer` va sin orden y con `maxRetransmits: 0`; los otros dos, fiables y ordenados. Las candidatas viajan dentro del SDP una vez reunidas, con un máximo de 2 s. `Impairment` solo existe con la feature `test-net`.

- [ ] **Paso 1: Pruebas que fallan**, con un segundo `Rtc` de `str0m` como técnico

```rust
async fn connects_and_delivers_video()                 // 100 imágenes; la primera es keyframe
async fn channels_reach_both_sides()                   // un mensaje por canal e idéntico contenido
async fn wrong_fingerprint_never_connects()            // se altera un byte de la huella en el SDP: ni Connected ni datos en 5 s
async fn slow_network_drops_old_frames()               // rate 1 Mbps, entrada 8 Mbps durante 5 s: la última imagen recibida tiene < 500 ms
async fn keyframe_request_after_loss()                 // con 2 % de pérdida, la recepción sigue tras 10 s
```

- [ ] **Paso 2:** `cargo test -p nx-transport --features test-net` → FAIL.
- [ ] **Paso 3:** Implementar con `clear_codecs().enable_h264(true).enable_bwe(Some(4 Mbps))` y verificación de huellas activa. Un solo hilo de red con prioridad alta.
- [ ] **Paso 4:** Repetir → PASS.
- [ ] **Paso 5:** Commit `feat: transporte WebRTC del cliente`.

### Task 5: Visor y medición de retraso (punto de decisión)

**Files:** Create: `apps/technician/` (Tauri, Vite), `apps/technician/src/viewer/{peer,render}.ts`, `tools/latency-probe/src/main.rs`; Test: `apps/technician/src/viewer/peer.test.ts`; Create: `docs/mediciones/etapa-1.md`

**Interfaces — Produces:**

```ts
export class ViewerPeer {
  constructor(ice: RTCIceServer[], video: HTMLVideoElement)
  createOffer(): Promise<string>
  acceptAnswer(sdp: string): Promise<void>
  send(ch: "pointer" | "input" | "control", data: Uint8Array): void
  onControl: (data: Uint8Array) => void
  onState: (s: "connecting" | "connected" | "lost") => void
  stats(): Promise<{ rttMs: number; fps: number; relayed: boolean }>
  close(): void
}
```

- [ ] **Paso 1: Pruebas que fallan** con `RTCPeerConnection` simulado: `jitterBufferTarget` queda en `0`; `pointer` se crea con `{ ordered: false, maxRetransmits: 0 }`; la oferta solo incluye H.264; `send` no lanza error si el canal está cerrado.
- [ ] **Paso 2:** `npm test --prefix apps/technician` → FAIL. Implementar. Repetir → PASS.
- [ ] **Paso 3:** Crear `latency-probe`. Abre una ventana que cambia de color al recibir un clic y el visor en la misma PC, sin servidor. Envía el clic por `pointer`/`input` y toma el tiempo hasta que `requestVideoFrameCallback` entrega el color nuevo. Hace 200 muestras, en menos de 60 s por perfil, e imprime p50, p95 y fps en JSON.
- [ ] **Paso 4:** Medir cada perfil: `lan` (sin alteración), `internet` (20 ms por sentido), `loss` (20 ms y 2 %) y `software`. De a uno, porque en paralelo compiten por la placa y falsean el resultado.
- [ ] **Paso 5: Decisión.** Metas p95: `lan` ≤ 60 ms y 60 fps; `internet` ≤ 110 ms (40 de red y 70); `software` 30 fps; `loss` sin crecimiento entre el primer y el último cuarto de las muestras. Anotar los resultados en `docs/mediciones/etapa-1.md`. **Si alguna meta se incumple por más de 25 %, parar y consultar al usuario** antes de probar `libwebrtc`. **Metas vigentes desde el 25 de diciembre de 2026**, tras medir y consultar al usuario: `lan` ≤ 100 ms y 55 fps; `internet` ≤ 140 ms; las demás no cambian. Se vuelven a medir con dos PC en la Tarea 14.
- [ ] **Paso 6:** Commit `feat: visor y medición de retraso`.

### Task 6: Relé

**Files:** Create: `crates/transport/src/relay.rs`, `deploy/coturn/turnserver.conf`, `deploy/README.md`; Modify: `crates/transport/src/host.rs`; Test: `crates/transport/tests/relay.rs`

**Interfaces — Consumes:** `HostPeer::accept`, `IceServer`. **Produces:** `pub async fn allocate(server: &IceServer) -> Result<Arc<dyn Conn + Send + Sync>, TransportError>`, que acepta `turn:host:3478?transport=udp` y `turns:host:443?transport=tcp`.

Para TLS, pasar al cliente de `turn` una `Conn` propia sobre `tokio-rustls` que separa los mensajes STUN y ChannelData por su longitud, con el relleno a 4 bytes que exige TCP.

- [ ] **Paso 1: Pruebas que fallan**

```rust
fn splits_coalesced_and_partial_messages()   // tres mensajes entregados en trozos de 1, 7 y 1000 bytes salen iguales y en orden
async fn rejects_invalid_certificate()       // certificado autofirmado: Err, sin enviar credenciales
async fn connects_through_udp_relay()        // servidor del crate `turn` local, candidatas directas retiradas: Connected { relayed: true }
async fn prefers_direct_path()               // con ambas opciones: relayed == false
```

- [ ] **Paso 2:** `cargo test -p nx-transport --features test-net --test relay` → FAIL. Implementar. Repetir → PASS.
- [ ] **Paso 3:** Configurar `coturn`: credenciales temporales por HMAC, TLS en 443, sin acceso a redes privadas (`denied-peer-ip` para rangos RFC 1918, loopback y enlace local) y cuota por usuario.
- [ ] **Paso 4 (requiere el VPS y el dominio):** Con el usuario, desplegar y probar con UDP bloqueado en el firewall de la PC del cliente. Esperado: `relayed == true` y sesión usable. Si aún no hay VPS, seguir y dejar este paso abierto.
- [ ] **Paso 5:** Commit `feat: relé por UDP y TLS`.

### Task 7: Código y confianza

**Files:** Create: `crates/trust/src/{lib,code,pake,sealed}.rs`; Test: `crates/trust/tests/{code,pake}.rs`

**Interfaces — Produces:**

```rust
pub struct Secret;                 // 8 dígitos; Debug imprime "***"; se borra de memoria al soltarse
pub struct AccessCode { pub session_id: String, pub secret: Secret }
impl AccessCode { pub fn generate(session_id: &str) -> Self; pub fn parse(input: &str) -> Result<Self, CodeError>; pub fn display(&self) -> String; }
pub enum Role { Host, Technician }
pub struct Handshake;
impl Handshake { pub fn start(role: Role, code: &AccessCode) -> (Handshake, Vec<u8>); pub fn finish(self, peer: &[u8]) -> Result<SecureChannel, TrustError>; }
pub enum Kind { Offer, Answer, Rejected, End }
pub struct SecureChannel;
impl SecureChannel { pub fn seal(&mut self, kind: Kind, body: &[u8]) -> Vec<u8>; pub fn open(&mut self, msg: &[u8]) -> Result<(Kind, Vec<u8>), TrustError>; }
pub struct CodeGuard;              // reglas del lado del cliente
impl CodeGuard { pub fn new(now: Instant) -> Self; pub fn begin_attempt(&mut self, now: Instant) -> Result<(), CodeError>; pub fn succeeded(&mut self); }
```

SPAKE2 Ed25519 con identidades `nx-host/1/<id>` y `nx-tech/1/<id>`. HKDF-SHA256 deriva una clave por sentido. Cada mensaje lleva HMAC-SHA256 de sentido, tipo, número de secuencia y contenido; la secuencia debe ser mayor que la última aceptada. **El técnico prueba primero que conoce el código**: el cliente no envía ningún mensaje firmado hasta abrir uno válido. Cada intento se cuenta al empezar, para que abandonar a mitad no salga gratis.

- [ ] **Paso 1: Pruebas que fallan**

```rust
fn accepts_spaces_and_dashes() { assert_eq!(AccessCode::parse(" 4821 9035-1167 ").unwrap().session_id, "4821"); }
fn rejects_wrong_length_and_letters()        // 11 y 13 dígitos, "4821 9035 116a"
fn display_groups_by_four()                  // "4821 9035 1167"
fn debug_never_shows_secret()
fn same_code_opens_offer_and_answer()
fn wrong_secret_fails_to_open()
fn swapped_sdp_is_detected()                 // cambiar un byte del cuerpo: Err
fn replayed_and_reflected_messages_fail()
fn fourth_attempt_is_blocked()               // tres begin_attempt Ok, el cuarto Err(TooManyAttempts)
fn code_expires_at_ten_minutes()             // 599 s Ok, 600 s Err(Expired)
fn code_is_single_use()                      // tras succeeded(), Err(Used)
```

- [ ] **Paso 2:** `cargo test -p nx-trust` → FAIL. Implementar. Repetir → PASS.
- [ ] **Paso 3:** Anotar en `deploy/README.md` que `spake2` no tiene auditoría independiente y que la revisión externa de la etapa 5 debe cubrir este crate.
- [ ] **Paso 4:** Commit `feat: código de acceso y negociación autenticada`.

### Task 8: Servidor y sesión del cliente

**Files:** Create: `crates/server/src/{main,config,rooms,limits,ws,ice}.rs`, `crates/agent/src/{lib,session,signal}.rs`, `crates/input/src/lib.rs` (solo el trait `InputSink`); Test: `crates/server/tests/rooms.rs`, `crates/agent/tests/session.rs`

**Interfaces — Consumes:** todos los tipos de las tareas 1, 4 y 7. **Produces:**

```rust
// servidor: GET /ws y GET /health
pub async fn serve(cfg: Config, listener: TcpListener) -> Result<(), ServerError>;
// entrada: crates/input
pub trait InputSink: Send { fn apply(&mut self, e: &InputEvent) -> Result<(), InputError>; }
// agente
pub struct Permissions { pub view: bool, pub control: bool }
pub enum AgentCommand { NewCode, Accept(Permissions), Reject, Finish }
pub enum AgentEvent {
    Code { display: String, expires_in_s: u32 },
    ConsentRequested { technician: String },
    Started { technician: String, permissions: Permissions },
    Reconnecting, Ended(EndReason), CodeInvalidated, ServerUnreachable,
}
pub fn spawn(cfg: AgentConfig) -> (mpsc::Sender<AgentCommand>, mpsc::Receiver<AgentEvent>);
```

`Config` lee cuentas de prueba (nombre y hash Argon2id del token) desde `config.toml`, fuera de Git. Orden de la negociación: `PeerJoined`, mensajes PAKE por `Relay`, oferta firmada, consentimiento y respuesta firmada. El cuerpo de `Answer` es JSON `{ sdp, permissions }`, para que el técnico sepa qué se le concedió. Datos en memoria; PostgreSQL llega en la etapa 2. Identificadores aleatorios sin repetir entre los activos.

- [ ] **Paso 1: Pruebas del servidor que fallan**

```rust
async fn relays_only_inside_the_pair()
async fn second_technician_gets_busy()
async fn unknown_and_expired_ids_look_the_same()      // ambos BadCode
async fn invalid_token_is_unauthorized()
async fn limits_joins()                               // 10 por minuto por técnico y 20 por IP: RateLimited
async fn resume_within_30_s_restores_pair()           // a los 31 s, PeerLeft
async fn malformed_or_oversized_closes_socket()
async fn logs_contain_no_payload_or_token()
```

- [ ] **Paso 2: Pruebas del agente que fallan**, con servidor real en un puerto local y video simulado

```rust
async fn no_answer_before_consent()                   // ninguna respuesta ni imagen hasta Accept
async fn reject_ends_without_media()
async fn wrong_code_three_times_invalidates()         // CodeInvalidated; el código correcto ya no sirve
async fn server_swapping_sdp_ends_with_security()     // un servidor malicioso cambia la huella
async fn session_survives_code_expiry()               // el reloj avanza 11 min tras Started
async fn session_survives_server_shutdown()           // conexión directa sigue recibiendo imágenes
async fn view_only_ignores_input()                    // sin control, ningún evento llega a InputSink
```

- [ ] **Paso 3:** `cargo test -p nx-server -p nx-agent` → FAIL. Implementar. En producción exigir `wss://`; `ws://` solo para `127.0.0.1`. Repetir → PASS.
- [ ] **Paso 4:** Commit `feat: servidor de encuentro y sesión del cliente`.

### Task 9: Mouse y teclado

**Files:** Create: `crates/input/src/{win,tracked}.rs`, `apps/technician/src/viewer/input.ts`; Modify: `crates/input/src/lib.rs`, `crates/agent/src/session.rs`; Test: `crates/input/tests/state.rs`, `apps/technician/src/viewer/input.test.ts`

**Interfaces — Consumes:** `InputSink` (Tarea 8). **Produces:**

```rust
pub struct WinInput;                       // SendInput por scancode y coordenadas absolutas
pub struct TrackedInput<S: InputSink>;     // recuerda lo pulsado; libera con ReleaseAll y al soltarse
```

```ts
export function toRemote(e: { clientX: number; clientY: number }, video: DOMRect, w: number, h: number): { x: number; y: number } | null
export function toScancode(code: string): { scancode: number; extended: boolean } | null
```

Se envían teclas físicas (scancode); la distribución de teclado de la PC del cliente decide el carácter.

- [ ] **Paso 1: Pruebas que fallan**

```rust
fn release_all_lifts_everything_pressed()    // Ctrl, A y botón izquierdo abajo: tres "up"
fn drop_releases_pressed_keys()
fn duplicate_up_is_ignored()
#[ignore = "hardware"] fn click_lands_with_scaling()   // ventana de prueba en su escala actual: diferencia <= 1 px
```

```ts
toRemote: el centro da 32768 ± 1; las bandas negras dan null; las esquinas dan 0 y 65535
toScancode: Semicolon → 0x27 (tecla ñ en español), ArrowUp → 0x48 extendida, NumpadEnter → 0x1c extendida, desconocida → null
al perder el foco la ventana se envía ReleaseAll
```

- [ ] **Paso 2:** Correr en paralelo `cargo test -p nx-input -- --include-ignored` y `npm test --prefix apps/technician` → FAIL. Implementar. Repetir → PASS. Repetir la prueba de clic con Windows al 100 % y al 150 %.
- [ ] **Paso 3:** `HostEvent::Disconnected` y cualquier final llaman a `ReleaseAll`. Windows bloquea el control de ventanas abiertas como administrador en esta etapa; mostrar al técnico "Esta ventana requiere permisos de administrador".
- [ ] **Paso 4:** A mano, con teclado español: `ñ`, `á`, `@`, Ctrl+C, Alt+Tab. Alt+Tab y la tecla Windows deben actuar en la PC remota mientras el visor tiene el foco, con un gancho de teclado en el lado Rust de la app del técnico.
- [ ] **Paso 5:** Commit `feat: control de mouse y teclado`.

### Task 10: Calidad adaptable y cursor

**Files:** Create: `crates/media/src/quality.rs`, `apps/technician/src/viewer/cursor.ts`; Modify: `crates/agent/src/session.rs`; Test: `crates/media/tests/quality.rs`, `apps/technician/src/viewer/cursor.test.ts`

**Interfaces — Produces:**

```rust
pub struct StreamParams { pub fps: u32, pub scale: f32, pub bitrate_bps: u32 }
pub struct QualityController;
impl QualityController { pub fn new(kind: EncoderKind) -> Self; pub fn on_bandwidth(&mut self, bps: u32, now: Instant) -> Option<StreamParams>; pub fn on_idle(&mut self, now: Instant) -> bool; }
```

| Ancho de banda estimado | fps | Escala |
|---|---|---|
| ≥ 6 Mbps | 60 (30 por software) | 1,0 |
| 3 a 6 Mbps | 30 | 1,0 |
| 1,5 a 3 Mbps | 30 | 0,75 |
| < 1,5 Mbps | 15 | 0,5 |

El video usa el 85 % de lo estimado, entre 300 kbps y 20 Mbps. Baja de nivel al instante; sube tras 5 s estables. A los 300 ms sin cambios, `on_idle` devuelve `true` una vez y se envía una imagen nítida a escala 1,0.

- [ ] **Paso 1: Pruebas que fallan:** un caso por fila de la tabla; límites de 300 kbps y 20 Mbps; bajada inmediata; subida a los 5 s y no a los 4,9 s; oscilar entre 2,9 y 3,1 Mbps durante 4 s no produce subidas; `on_idle` una sola vez hasta el próximo cambio. En TypeScript: el cursor local se mueve sin esperar al remoto y usa la última forma recibida.
- [ ] **Paso 2:** `cargo test -p nx-media --test quality` y `npm test --prefix apps/technician` en paralelo → FAIL. Implementar y conectar en la sesión. Repetir → PASS.
- [ ] **Paso 3:** Repetir los cuatro perfiles de `latency-probe`: ninguno empeora más de 10 % frente a la Tarea 5. Añadir las cifras a `docs/mediciones/etapa-1.md`.
- [ ] **Paso 4:** Commit `feat: calidad adaptable y cursor local`.

### Task 11: App del cliente

**Files:** Create: `apps/client/src-tauri/src/{main,commands}.rs`, `apps/client/src/{main.ts,state.ts,i18n/es.json}`, `apps/client/src/views/{code,consent,active,ended}.ts`; Test: `apps/client/src/state.test.ts`

**Interfaces — Consumes:** `AgentCommand` y `AgentEvent`. **Produces:** `reduce(state: ClientState, event: AgentEvent): ClientState`, con vistas `code | consent | active | ended | offline`.

Textos fijados: "Dictá este código a tu técnico"; "Nunca lo compartas con alguien que te llamó sin que lo pidieras."; "Vence en {tiempo}"; "Nuevo código"; "{nombre} quiere conectarse a tu PC"; "Ver mi pantalla"; "Controlar mouse y teclado"; "Aceptar"; "Rechazar"; "{nombre} está conectado"; "Finalizar".

- [ ] **Paso 1: Pruebas que fallan:** cada evento lleva a su vista; el consentimiento muestra que el nombre **no está verificado** en esta versión; rechazar vuelve a un código nuevo; ver no se puede desmarcar si se acepta; al terminar se muestra el motivo en español.
- [ ] **Paso 2:** `npm test --prefix apps/client` → FAIL. Implementar. Repetir → PASS.
- [ ] **Paso 3:** El aviso de sesión es una ventana siempre encima, de 320×56, movible, que no se puede cerrar sin finalizar. "Aceptar" no tiene el foco inicial y se habilita tras 1 s, para evitar una aceptación accidental.
- [ ] **Paso 4:** Tauri con CSP estricta, sin contenido remoto y solo con los comandos del agente. Comprobar que el ejecutable funciona copiado solo a otra carpeta y no deja servicios ni tareas.
- [ ] **Paso 5:** Commit `feat: app del cliente`.

### Task 12: App del técnico

**Files:** Create: `apps/technician/src-tauri/src/{main,signal,keyboard}.rs`, `apps/technician/src/{main.ts,state.ts,i18n/es.json}`, `apps/technician/src/views/{connect,session}.ts`; Test: `apps/technician/src/state.test.ts`, `apps/technician/src-tauri/tests/signal.rs`

**Interfaces — Consumes:** `ViewerPeer`, `Handshake`, `SecureChannel`. **Produces:** comandos Tauri `connect(code) -> IceServer[]`, `send_offer(sdp) -> string` (la respuesta ya verificada) y `finish()`. El secreto y las claves quedan en Rust; la interfaz solo recibe SDP verificado.

- [ ] **Paso 1: Pruebas que fallan:** una respuesta alterada no llega a `acceptAnswer`; `BadCode`, `Busy`, `RateLimited`, `Rejected` y servidor caído muestran mensajes distintos; el campo de código se vacía tras cada intento; `ScreenProtected(true)` muestra "Pantalla protegida: el cliente debe responder en su PC".
- [ ] **Paso 2:** `cargo test -p nx-technician` y `npm test --prefix apps/technician` en paralelo → FAIL. Implementar. Repetir → PASS.
- [ ] **Paso 3:** Barra inferior con conexión directa o por relé, ms, fps y "Finalizar". El token de prueba se guarda con DPAPI.
- [ ] **Paso 4:** Commit `feat: app del técnico`.

### Task 13: Cortes y recuperación

**Files:** Modify: `crates/agent/src/session.rs`, `apps/technician/src-tauri/src/signal.rs`, `apps/technician/src/viewer/peer.ts`; Test: `crates/agent/tests/recovery.rs`

Al perder la conexión, el técnico envía una oferta nueva firmada con el **mismo** `SecureChannel`. El cliente la acepta durante 30 s sin pedir permiso otra vez y con los permisos ya concedidos.

- [ ] **Paso 1: Pruebas que fallan**

```rust
async fn reconnects_within_30_s_without_new_consent()
async fn ends_after_30_s()                       // Ended(ConnectionLost)
async fn old_offer_cannot_resume()               // repetir la oferta original: rechazada
async fn cannot_resume_after_finish()
async fn keys_are_released_on_disconnect()       // antes de emitir Reconnecting
async fn resolution_change_keeps_session()
async fn encoder_failure_switches_to_software()  // Stats { hardware: false }
async fn client_exit_notifies_technician()       // End { ClientFinished } en < 1 s
```

- [ ] **Paso 2:** `cargo test -p nx-agent --test recovery` → FAIL. Implementar. Repetir → PASS.
- [ ] **Paso 3:** A mano: suspender la PC del cliente durante 10 s y durante 60 s. Esperado: se recupera en el primer caso y termina con motivo claro en el segundo.
- [ ] **Paso 4:** Commit `feat: recuperación de cortes`.

### Task 14: Comprobación completa

**Files:** Create: `README.md`, `scripts/check.ps1`; Modify: `docs/mediciones/etapa-1.md`

- [ ] **Paso 1:** `scripts/check.ps1` compila una vez y luego corre a la vez las pruebas de Rust sin hardware, las dos de TypeScript, clippy y `cargo deny`. Después, y de a una, las de hardware. Sale con error si falla cualquiera.
- [ ] **Paso 2 (requiere la segunda PC):** Sesión real en red local: código, consentimiento, control durante 15 minutos y final desde cada lado. Medir y anotar.
- [ ] **Paso 3 (requiere el VPS):** Lo mismo entre dos conexiones a internet distintas, directa y por relé.
- [ ] **Paso 4:** Capturar el tráfico del servidor durante una sesión y confirmar que no aparecen los 8 dígitos ni contenido de la sesión.
- [ ] **Paso 5:** Una persona sin conocimientos técnicos inicia una sesión sin ayuda escrita. Anotar dónde duda.
- [ ] **Paso 6:** `README.md`: cómo compilar, levantar el servidor local y correr las pruebas, y los límites de esta etapa.
- [ ] **Paso 7:** Commit `docs: comprobación de la etapa 1`.

## Queda para otras etapas

Nombre verificado del técnico, segundo paso, historial y permiso de administrador (etapa 2). Acceso sin nadie presente (3). Pestañas, varios monitores, archivos, chat y portapapeles (4). Firma, actualizaciones y revisión externa (5).
