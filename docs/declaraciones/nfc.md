---
id: nfc
tipo: declaracion
capa: pieza
codigo: usuario/nfc
depende_de: [controlador, biblioteca]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314]
zonas_protegidas: []
---

# nfc

## Qué hace y qué promete

Biblioteca de NFC para el módulo y para programas, sobre el trait `LectorNfc`.

| Módulo | Para qué |
|---|---|
| `ndef` | registros NDEF y TLV |
| `etiqueta` | leer y escribir NDEF en los tipos 1 a 5 |
| `emulacion` | la aplicación de una etiqueta tipo 4 |
| `isodep` | ISO 14443-4, como lector y como tarjeta |
| `pn53x` | tramas y órdenes de PN532/PN533 sobre un `Enlace53x` |
| `hsu` | un PN532 en un puerto serie |

Investigación: [I-109](../investigacion/externa/I-109.md).

## Se toca libremente
Plazos.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- Todo lo que viene de la etiqueta se valida: largos y punteros.

### Lo que falta
- Nada se compiló ni se probó.
- Escribir en tipo 1 dinámico; en tipo 2, pasar del bloque 255 (cambio de sector).
- Dar formato a etiquetas en blanco.
- Tipo 3: volver a sondear con el sistema 12FC. ISO 15693 de más de 256 bloques.

## Pruebas
Ninguna propia.
