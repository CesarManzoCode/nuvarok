---
id: red-usb
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/red-usb
depende_de: [controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# red-usb

## Qué hace y qué promete
Lo común de todo Ethernet por USB. `Adaptador<C: Chip>` es el `ControladorRed`:
lecturas siempre en vuelo, envío con agregación cuando ya hay transferencias
esperando, despejar puntos que rechazan, reiniciar colas tras 8 errores
seguidos y soltar el aparato tras 4 reinicios, retiro, suspender y reanudar,
contadores. Cada módulo pone `Chip`. Trae además MII (autonegociación y
enlace), tablas de multidifusión y la MAC al azar cuando el chip no da una.

## Se toca libremente
`util` y `mii`, contra la norma.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- El contrato de `Chip::armar`: `false` sin tocar el búfer si no cabe; vacío
  siempre cabe. Lo usan los cinco módulos.

## Pruebas
Ninguna automática; nada probado en hardware.

### Lo que falta
- Una sola cola por sentido; no se usan corrientes de USB.
- El ahorro es el del puerto al suspender; no hay ahorro en marcha.
