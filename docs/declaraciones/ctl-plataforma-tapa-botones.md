---
id: ctl-plataforma-tapa-botones
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/tapa-botones
depende_de: [controlador, plataforma]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-tapa-botones

## Qué hace y qué promete
La tapa (`PNP0C0D`), los botones de encendido y reposo (`PNP0C0C`, `PNP0C0E`), los botones por
GPIO (`PNP0C40`) y los genéricos (`ACPI0011`). Fuentes en
[I-083](../investigacion/externa/I-083.md).

Solo informa: qué pasa al cerrar la tapa o pulsar el encendido lo decide `politica-energia`.

## Se toca libremente
Textos.

## No tocar sin revisar
Que no actúe: una segunda política apagaría o suspendería dos veces.

## Dónde tener más cuidado
El sentido de cada línea GPIO (activa en alto o en bajo).

## Pruebas
Ninguna: sin probar en hardware.

## Lo que falta
- No despierta al sistema por sus líneas: el servicio de GPIO no lo admite.
