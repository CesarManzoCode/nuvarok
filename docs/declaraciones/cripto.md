---
id: cripto
tipo: declaracion
capa: pieza
codigo: usuario/cripto
depende_de: [comun, biblioteca]
decisiones: [D-011, D-017, D-029, D-045]
errores: []
zonas_protegidas:
  - ruta: usuario/cripto/src/argon2.rs#derivar
    huella: ""
    motivo: "Argon2id y Argon2i (RFC 9106): un error de un índice no falla al compilar, da otra etiqueta, y las contraseñas guardadas y las claves de disco dejan de abrir."
  - ruta: usuario/cripto/src/argon2.rs#llenar_porcion_de_todos
    huella: ""
    motivo: "Hilos que escriben a la vez en la misma memoria con `unsafe`; correcto solo porque dentro de una porción los carriles no dependen entre sí y se espera a todos antes de la siguiente."
  - ruta: usuario/cripto/src/blake2b.rs#comprimir
    huella: ""
    motivo: "De BLAKE2b depende toda la derivación de Argon2."
  - ruta: usuario/cripto/src/aes.rs#Aes
    huella: ""
    motivo: "La cifra y su expansión de clave. La versión por software no puede tener tablas ni saltos que dependan de la clave o los datos (delatan la clave por el tiempo o la caché)."
  - ruta: usuario/cripto/src/aes_x86.rs#aesni
    huella: ""
    motivo: "Ensamblador que escribe memoria a partir de un puntero y una cuenta, y que solo puede ejecutarse tras comprobar CPUID y XCR0."
  - ruta: usuario/cripto/src/xts.rs#Xts
    huella: ""
    motivo: "Cómo queda cifrado cada sector en el disco: cambiar el ajuste, el multiplicador o el robo de texto deja ilegibles los volúmenes existentes."
  - ruta: usuario/cripto/src/entero.rs#montgomery
    huella: ""
    motivo: "De esta multiplicación dependen RSA y las curvas: un error no falla al compilar, rechaza firmas buenas o acepta malas."
  - ruta: usuario/cripto/src/rsa.rs#Publica
    huella: ""
    motivo: "Aflojar la comparación del relleno permite falsificar firmas."
  - ruta: usuario/cripto/src/ec.rs#Grupo
    huella: ""
    motivo: "La validación de puntos y escalares y la multiplicación sin saltos por la clave privada."
  - ruta: usuario/cripto/src/ec.rs#sswu
    huella: ""
    motivo: "De un error aquí sale otra contraseña de SAE y ninguna red WPA3 abre; un salto que dependa del valor la delata."
  - ruta: usuario/cripto/src/ed25519.rs#verificar
    huella: ""
    motivo: "Las comprobaciones de codificación canónica y de orden pequeño."
  - ruta: usuario/cripto/src/gcm.rs#multiplicar
    huella: ""
    motivo: "La autenticación de AES-GCM, sin tablas ni saltos por la clave."
  - ruta: usuario/cripto/src/lib.rs#borrar_todo
    huella: ""
    motivo: "Las escrituras volátiles son lo que impide que el compilador quite el borrado de las claves."
---

# cripto

La caja de primitivas de cifrado del modo usuario (`usuario/cripto`), escrita
el 2026-12-21 a partir de las especificaciones, sin copiar código
([D-011](../decisiones/D-011.md), [D-029](../decisiones/D-029.md)). La usan
[cifrado](cifrado.md), [usuarios](usuarios.md), [btrfs](btrfs.md),
[wifi-seguridad](wifi-seguridad.md) y [paquetes](paquetes.md) (lo de claves públicas y AEAD, del 2026-12-22). Lo
aprendido está en [I-041](../investigacion/externa/I-041.md).

## Qué hace y qué promete
- `aes::Aes`: AES-128, 192 y 256; bloques sueltos o seguidos. Con AES-NI (8
  bloques a la vez) o VAES (16) cuando CPUID y XCR0 lo dicen (`aes::Motor`);
  si no, por software en tiempo constante (caja S calculada como inverso en
  GF(2^8) sobre planos de bits). `con_motor` deja probar cada camino.
- `xts::Xts`: AES-XTS (IEEE 1619) por unidad numerada, con robo de texto;
  claves de 32, 48 o 64 bytes. Una unidad de menos de 16 bytes es un error de
  quien llama (se detiene con su mensaje).
- `sha1`, `sha256`, `sha512` (incrementales por `resumen::Resumen`, o por
  nombre con `Algoritmo`), `hmac` y `pbkdf2`.
- `argon2::{argon2id, argon2i}` y `blake2b`.
- `Hash` (SHA-1, 224, 256, 384 y 512 elegidos en el momento, por partes y con
  HMAC) y `hkdf`.
- `gcm::Gcm` y `chacha` (ChaCha20-Poly1305): cifran en su sitio; al descifrar,
  si la etiqueta no es, no tocan nada.
- `rsa::{Publica, Privada}` (PKCS#1 v1.5 y PSS, 1024 a 8192 bits; firmar desde
  el 2026-12-25), `ed25519::verificar`, `ec` (P-256 y P-384: ECDSA para
  verificar y firmar, y ECDH) y `x25519`. Puntos, escalares y claves se validan.
- `ec::GrupoEc` (2026-12-25): sumar, multiplicar, negar, sacar la y de una x,
  el mapa SWU simplificado y la aritmética módulo el orden, con puntos `x || y`.
  Lo pide SAE ([wifi-seguridad](wifi-seguridad.md)).
- `cmac`, `ccm` (nonce de 13 bytes) y `envoltura` (RFC 3394) (2026-12-25).
- `md` (MD4 y MD5), `rc4` y `des` (2026-12-25): rotos, solo para WEP, TKIP y
  MSCHAPv2. No se usan en nada nuevo; `Algoritmo` y `Hash` no los ofrecen.
  `des` da además descifrado y Triple DES de tres claves (2026-12-27), solo para
  la clave de administración de PIV ([tarjetas](tarjetas.md)).
- `igual_constante`, `borrar`, `borrar_todo`. Las claves expandidas de `Aes`
  se borran al soltarlas.
- `cmac::cmac` (AES-128-CMAC, RFC 4493) sobre una lista de partes, y
  `bluetooth` (2026-12-25): las funciones del emparejamiento del Core
  Specification 5.4 (`e`, `c1`, `s1`, `ah`, `f4`, `f5`, `f6`, `g2`, `h6`,
  `h7`, las dos derivaciones entre transportes, la firma de ATT y ECDH P-256).
  Todo entra y sale en el orden del aire. Escrito sin vectores: ver más abajo.

El crate llega al proceso de Linux (por `usuarios` y por `archivos` y `btrfs`): lo
nuevo no usa registros vectoriales. El flujo de AES-GCM y ChaCha20 se suma por
palabras de 64 bits (2026-12-23, escrito sin probar en la máquina real).

`depuracion-red` conserva su propio SHA-256 y HMAC: no se cambió.

## Se toca libremente
Agregar algoritmos; el rendimiento de cualquiera mientras sus vectores den lo
mismo.

## No tocar sin revisar
Las zonas del encabezado, cada una con su motivo. Tras tocarlas tienen que
pasar los vectores de la sección de pruebas de [inicio](inicio.md), con todos
los motores.

## Dónde tener más cuidado
- Lo de claves públicas, HKDF y AEAD no tiene todavía vectores en
  [inicio](inicio.md), y `cmac` y `bluetooth` tampoco: los vectores son los del
  RFC 4493 y los del apéndice D del volumen 3, parte H, del Core Specification.
  Un orden de bytes equivocado no se ve hasta que un aparato rechaza el
  emparejamiento.
  [inicio](inicio.md).
- Lo del 2026-12-25 está escrito sin compilar ni probar; las tablas de DES sí se
  comprobaron aparte contra dos vectores conocidos.
- `ec::firmar` pide azar nuevo en cada firma: repetirlo delata la clave.
- La versión por software de AES es mucho más lenta que la del procesador.
- El borrado cubre las claves que guarda la caja; no los registros ni las
  copias que el compilador deje en la pila.
- Los hilos de Argon2 comparten memoria sin candados.

## Pruebas
La sección `cifrado` de [inicio](inicio.md): FIPS-197 e IEEE 1619 (vectores 1,
2, 4, 10, 15, 18) con cada motor y comparación entre motores; SHA, HMAC (RFC
2202 y 4231), PBKDF2 (RFC 6070 y 7914); Argon2id y Argon2i del RFC 9106;
velocidad de XTS. BLAKE2b y los valores intermedios de Argon2id se comprueban
además en la sección `servicio_usuarios`.
