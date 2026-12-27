---
id: ctl-entrada-elan-i2c
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/elan-i2c
depende_de: [biblioteca, controlador, tactil]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-elan-i2c

Módulo de la familia `entrada` ([entrada](entrada.md)): paneles Elan por I²C y, con otra regla, por SMBus. Investigación: [I-120](../investigacion/externa/I-120.md).

## Qué hace y qué promete
- Modo absoluto, hasta cinco dedos, presión y botones; la palanca se anuncia al
  llegar su primer informe. Suspender lo duerme y reanudar lo reinicia.

## Lo que falta
- Por SMBus no llega ningún aparato: `buses` no publica los de SMBus, y nada pasa
  un panel de PS/2 a SMBus.
- No actualiza el firmware del panel.

## Pruebas
Sin pruebas automáticas; no se ha probado con el aparato.
