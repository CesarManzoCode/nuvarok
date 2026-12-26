---
id: paquetes
tipo: declaracion
capa: pieza
codigo: usuario/paquetes
depende_de: [cripto, compresion]
decisiones: [D-011, D-017, D-029, D-045]
errores: [E-267]
zonas_protegidas:
  - ruta: usuario/paquetes/src/openpgp.rs#Llavero
    huella: ""
    motivo: "Decide quién firmó algo que se va a instalar. Sin huellas fijadas por quien llama no se da nada por bueno."
  - ruta: usuario/paquetes/src/openpgp/certificado.rs#puede_firmar
    huella: ""
    motivo: "Caducidad, revocación, usos y firma cruzada: aflojar una regla deja firmar con una clave que ya no debe."
  - ruta: usuario/paquetes/src/x509.rs#verificar_cadena
    huella: ""
    motivo: "Lo único que impide que cualquiera se haga pasar por el servidor."
  - ruta: usuario/paquetes/src/tls.rs#conectar
    huella: ""
    motivo: "El orden del saludo y qué se comprueba antes de dar la conexión por buena."
  - ruta: usuario/paquetes/src/rutas.rs#resolver
    huella: ""
    motivo: "Que un archivo desempaquetado no escriba fuera de su raíz."
---

# paquetes

Lo que hace falta para bajar una distribución sin fiarse de la red (`usuario/paquetes`),
escrita el 2026-12-22 a partir de las especificaciones, sin copiar código
([D-011](../decisiones/D-011.md), [D-029](../decisiones/D-029.md)). Es una biblioteca:
no instala, no toca discos ni red; los bytes los entrega quien la usa. La usan
[distribuciones](distribuciones.md) y [wifi-seguridad](wifi-seguridad.md).

## Qué hace y qué promete
Todo en flujo sobre el rasgo `Leer` (`Ok(0)` es el fin); TLS sobre `Transporte`
(leer y escribir). Los datos son hostiles: ningún tamaño declarado reserva sin tope.

- `openpgp::Llavero`: `leer`, `agregar`, `fijar(&[Huella])`, `verificar(datos, firma, ahora)`,
  `verificar_flujo`, `verificador` (por trozos) y `verificar_claro` (devuelve el texto
  firmado, con LF entre líneas y sin el salto que precede a la firma
  ([E-267](../errores/E-267.md)): solo ese texto es de fiar). Sin `fijar` contesta `SinHuellasFijadas`.
  `Quien` trae la huella primaria, la de la clave que firmó y la fecha. Claves v4 y v6,
  firmas v4 y v6; RSA ≥ 2048, Ed25519 (algoritmos 22 y 27), ECDSA P-256 y P-384. La
  clave tiene que valer en `ahora` (no solo cuando firmó). Toda revocación invalida,
  sea cual sea su razón. SHA-1 no vale para datos; en firmas sobre claves solo si son
  anteriores a 2019-01-19.
- `tls::Conexion::conectar(transporte, &Config)`: 1.3 y 1.2 (ECDHE con X25519 y P-256,
  AES-GCM y ChaCha20-Poly1305); `recibir`, `mandar`, `cerrar`; también es `Leer` y
  `Transporte`. `Config::semilla` son 32 bytes de `azar_obtener`, nuevos cada vez.
  Ofrece `http/1.1` por ALPN. Un corte sin `close_notify` es `Cortado`.
- `tls::Conexion::conectar_con(…, &Opciones)` (2026-12-25), para 802.1X
  ([wifi-seguridad](wifi-seguridad.md)): de qué se fía (`Confianza`: nombre, solo la
  raíz, una huella o nada), `Identidad` de cliente (PEM o DER; RSA, P-256 y P-384) y
  el ALPN; `exportar` saca claves de la sesión y `huella` dice qué certificado llegó.
  `conectar` sigue igual: siempre comprueba cadena y nombre. Las claves cifradas con
  contraseña y PKCS#12 no se leen (`ErrorIdentidad`).
- `x509::Raices`: `agregar_der`, `agregar_pem`. La cadena se comprueba contra ellas:
  firmas, fechas, nombre (también direcciones IP), usos, largo de ruta y restricciones
  de nombres. No consulta revocación (CRL ni OCSP).
- `zstd::Zstd` (ventana hasta 128 MiB, o hasta 2 GiB si se pide), `xz::Xz` (LZMA2,
  delta y BCJ x86; diccionario hasta 256 MiB o lo que se diga), `gzip::Gzip`, y
  `comprimido::abrir`, que elige. Comprueban todas sus sumas; la de un marco solo se
  conoce al final: lo leído no está comprobado hasta que `leer` devuelve 0.
  Ni bzip2 (ninguna de las distribuciones lo pide) ni diccionarios.
- `tar::Tar`, `ar::Ar`, `cpio::Cpio`: `siguiente` y luego `Leer` (en tar también
  `leer_tramo`, para no escribir los huecos de un disperso). Al final gastan el resto
  del flujo, para que el descompresor compruebe sus sumas.
- `rutas::sanear` (lo hacen ya los archivadores) y `rutas::resolver`: quien desempaqueta
  crea cada cosa en lo que devuelve `resolver` con los enlaces que ya haya puesto.

- TLS pide al transporte hasta 32 KiB de una vez y guarda, cifrado, lo que sobre del registro en curso: tras la
  conexión no se lee del transporte por fuera de ella (2026-12-23, escrito, sin probar en la máquina real).

## Se toca libremente
Formatos y algoritmos nuevos; rendimiento; mensajes.

## No tocar sin revisar
Las zonas del encabezado, cada una con su motivo.

## Dónde tener más cuidado
- Al comprobar un archivo grande por firma suelta, comprobar antes de usarlo, no a la
  vez que se desempaqueta.
- El deflate solo decodifica bit a bit los códigos de más de 9 bits
  ([compresion](compresion.md), 2026-12-23, escrito sin probar en la máquina real).

## Pruebas
Todavía no hay ninguna en [inicio](inicio.md): la pieza compila y no se ha ejecutado.
Se comprobaron aparte, con cuentas propias, las constantes de las curvas, la suma de
puntos y la multiplicación de GHASH.
