---
id: tarjetas
tipo: declaracion
capa: pieza
codigo: usuario/tarjetas
depende_de: [biblioteca, controlador, cripto]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314]
zonas_protegidas: []
---

# tarjetas

## Qué hace y qué promete

Tarjetas inteligentes para programas, sobre un `LectorTarjetas`.
- `Tarjeta`: APDU con encadenamiento, `61xx` y `6Cxx`; SELECT, binarios, azar.
- `piv` (SP 800-73-4): objetos y certificados, PIN y PUK, firmar, descifrar, ECDH, generar,
  y la autenticación mutua de administración (9B) con AES o Triple DES, que piden
  escribir objetos y certificados y generar.
- `openpgp` (3.4): datos, PIN, firmar, descifrar, ECDH, autenticar, claves públicas,
  generar e importar (RSA y P-256/384/521), con su huella v4.
- `claves`: lee claves privadas sin cifrar en PEM o DER (PKCS#8, PKCS#1, SEC 1).

Investigación: [I-109](../investigacion/externa/I-109.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- Tres PIN equivocados bloquean la tarjeta.
- Generar o importar reemplaza la clave que hubiera, sin copia.

### Lo que falta
- Nada se compiló ni se probó.
- PIV: cambiar la clave de administración e importar claves (extensiones de
  fabricante, no son de SP 800-73); mensajería segura y canal virtual;
  certificados comprimidos.
- OpenPGP: importar Ed25519, X25519, brainpool y claves cifradas o en formato
  OpenPGP; `KDF-DO`; bloque de PIN formato 2.
- READ RECORD y los canales lógicos.

## Pruebas
Ninguna propia.
