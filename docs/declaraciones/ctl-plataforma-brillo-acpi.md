---
id: ctl-plataforma-brillo-acpi
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/brillo-acpi
depende_de: [controlador, plataforma]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-brillo-acpi

## Qué hace y qué promete
El brillo de la pantalla por `_BCL`, `_BCM` y `_BQC`, y las teclas de brillo que llegan como
`Notify`. Se elige por `acpi-ambito/salida-de-video`. Fuentes en
[I-083](../investigacion/externa/I-083.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Solo se escriben niveles que están en `_BCL`.

## Dónde tener más cuidado
Los dos primeros de `_BCL` son preferencias, no niveles aparte.

## Pruebas
Ninguna: sin probar en hardware.

## Lo que falta
- No se llama a `_DOS`: hay firmware que sigue cambiando el brillo solo.
- Equipos cuyo brillo es de la tarjeta gráfica y no del ACPI: es de su controlador.
