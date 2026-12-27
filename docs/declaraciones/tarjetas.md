---
id: tarjetas
tipo: declaracion
capa: pieza
codigo: usuario/tarjetas
depende_de: [controlador]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314]
zonas_protegidas: []
---

# tarjetas

## Qué hace y qué promete

Tarjetas inteligentes para programas, sobre un `LectorTarjetas`.
- `Tarjeta`: APDU con encadenamiento, `61xx` y `6Cxx`; SELECT, binarios, azar.
- `piv` (SP 800-73-4): objetos y certificados, PIN y PUK, firmar, descifrar, ECDH, generar.
- `openpgp` (3.4): datos, PIN, firmar, descifrar, ECDH, autenticar, claves públicas, generar.

Investigación: [I-109](../investigacion/externa/I-109.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- Tres PIN equivocados bloquean la tarjeta.
- Generar un par reemplaza la clave que hubiera, sin copia.

### Lo que falta
- Nada se compiló ni se probó.
- Autenticación de administración de PIV (clave 9B): escribir objetos y generar la piden.
- Mensajería segura y canal virtual de PIV; certificados comprimidos.
- OpenPGP: importar claves, cambiar algoritmos, `KDF-DO`, bloque de PIN formato 2.
- READ RECORD y los canales lógicos.

## Pruebas
Ninguna propia.
