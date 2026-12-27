---
id: ctl-camara-ipu6
tipo: declaracion
capa: pieza
codigo: usuario/controladores/camara/ipu6
depende_de: [controlador, camara, pci]
decisiones: [D-011, D-029, D-035]
errores: [E-314]
zonas_protegidas:
  - ruta: usuario/controladores/camara/ipu6/src/tablas.rs
    huella: ""
    motivo: "Valores del PHY tomados del aparato; no se editan a mano."
  - ruta: usuario/controladores/camara/ipu6/src/siete/tablas_mmu.rs
    huella: ""
    motivo: "Valores de la MMU del IPU7 tomados del aparato; no se editan a mano."
  - ruta: usuario/controladores/camara/ipu6/src/siete/phy.rs#configurar
    huella: ""
    motivo: "Secuencia y valores del D-PHY, cotejados con su fuente."
  - ruta: usuario/controladores/camara/ipu6/src/contrafuerte.rs#autenticar
    huella: ""
    motivo: "Protocolo con el coprocesador de seguridad, cotejado con su fuente."
---

# ctl-camara-ipu6

Módulo de la familia `camara`: el subsistema de entrada (ISYS) y los receptores CSI-2 del
IPU6 de Intel: Tiger Lake (8086:9a19), Jasper Lake (4e19), Alder y Raptor Lake (465d, a75d,
462e) y Meteor Lake (7d19); y en `src/siete`, el IPU7 de Lunar Lake (645d) y el IPU7.5 de
Panther Lake (b05d). Investigación: [I-107](../investigacion/externa/I-107.md).

## Qué hace y qué promete
- Es un `Receptor` de 4 a 8 puertos según el chip; uno captura a la vez.
- Entrega RAW10 empaquetado de CSI-2, con las líneas en múltiplos de 64 bytes.
- El firmware (`intel/ipu/*.bin`) lo verifica el coprocesador de seguridad; si falta o no lo
  acepta, el arranque del módulo falla diciendo cuál y por qué.
- El subsistema de entrada solo tiene energía mientras se captura.
- Si no se puede apagar tras una captura, los búferes se quedan fijados.
- El procesador de imagen (PSYS) es cerrado y no se usa: la imagen la arma el servicio.

## Se toca libremente
Los textos del diario y de `describir`.

## No tocar sin revisar
- `tablas.rs` y `contrafuerte.rs#autenticar`.
- El orden de `parar` y de `encender`: es el que espera el firmware.

## Dónde tener más cuidado
El IPU6 tiene su propia MMU: cada memoria que vaya a tocar se fija en la del sistema y
además se mapea en la suya, y se vacía de la caché del procesador lo que se le escribe.

## Pruebas
No hay pruebas automáticas ni máquina de prueba con este aparato.

## Lo que falta
- IPU8: otro PHY, otra MMU y otras órdenes.
- C-PHY en el IPU7.
- Chips sin arranque verificado (de ingeniería).
- Capturar dos sensores a la vez.
- El ajuste de consumo del búfer interno (umbrales de despertar); solo se pide latencia
  corta mientras se captura.
- El generador de patrones de prueba.
