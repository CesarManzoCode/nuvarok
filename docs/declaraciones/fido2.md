---
id: fido2
tipo: declaracion
capa: pieza
codigo: usuario/fido2
depende_de: [controlador, biblioteca, cripto, compresion]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314]
zonas_protegidas: []
---

# fido2

## Qué hace y qué promete

FIDO para programas, sobre una `LlaveFido` (la de [buses](buses.md) u otra).

| Módulo | Para qué |
|---|---|
| `ctap2` | CTAP 2.0 y 2.1: información, crear, firmar, elegir, restablecer |
| `pin` | protocolos PIN/UV 1 y 2, poner y cambiar, permisos con PIN o con la verificación de la llave |
| `gestion` | credenciales residentes y `authenticatorConfig` |
| `huellas` | `authenticatorBioEnrollment`: el sensor, apuntar un dedo muestra a muestra, listar, nombrar y borrar |
| `blobs` | `authenticatorLargeBlobs`: el arreglo de la llave y el dato de cada credencial, cifrado con su `largeBlobKey` |
| `u2f` | CTAP1: versión, registrar, autenticar |
| `atestacion` | firmas y atestaciones `packed`, `fido-u2f`, `none` |
| `cbor` | el CBOR de CTAP |

- Las respuestas se comprueban: el sitio de los datos firmados y la firma de la atestación.
  Confiar en el certificado del fabricante lo decide quien llama.
- El estado CTAP de un fallo se recupera con `estado_de`.
- Extensiones: `credProtect`, `hmac-secret` (una o dos sales por aserción, con el secreto ya
  descifrado) y `largeBlobKey`.
- Huellas y gestión de credenciales prueban la orden definitiva y, si la llave no la conoce,
  la previa (0x40 y 0x41).

Investigación: [I-109](../investigacion/externa/I-109.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- Un PIN equivocado gasta un intento de la llave; agotarlos solo se arregla restableciéndola.
- Las claves compartidas y el permiso se borran de memoria al soltarlos.

### Lo que falta
- Nada se compiló ni se probó.
- Extensiones `credBlob` y `minPinLength`.
- Atestaciones `tpm`, `android-*` y `apple`; `packed` con certificado que no sea ES256; ES384.
- El PIN no se normaliza en Unicode NFC.
- Los KEEPALIVE no llegan por este trait: se piden a la llave con `avisar_estado`.

## Pruebas
Ninguna propia.
