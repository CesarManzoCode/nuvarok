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
    motivo: "Valores de las MMU del IPU7 y el IPU8 tomados del aparato; no se editan a mano."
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
462e) y Meteor Lake (7d19); y en `src/siete`, el IPU7 de Lunar Lake (645d), el IPU7.5 de
Panther Lake (b05d) y el IPU8 de Nova Lake (d719). Investigación: [I-107](../investigacion/externa/I-107.md).

## Qué hace y qué promete
- Es un `Receptor` de 4 a 8 puertos según el chip; capturan hasta cuatro a la vez, cada uno
  en su flujo del firmware y en su ventana de la MMU (256 MiB), que se suelta sola.
- Lo que comparten se toca solo con el primero y el último: la energía y el firmware de la
  entrada, la verificación del firmware y, en el PHY de doble carril, su configuración: se
  hace al encenderlo para todos los sensores que el servicio anunció en sus puertos.
- Entrega RAW10 empaquetado de CSI-2, con las líneas en múltiplos de 64 bytes.
- El firmware (`intel/ipu/*.bin`) lo verifica el coprocesador de seguridad; si falta o no lo
  acepta, el arranque del módulo falla diciendo cuál y por qué.
- El subsistema de entrada solo tiene energía mientras se captura.
- Si no se puede apagar tras una captura, o un flujo no se cierra mientras otro sigue, sus
  búferes se quedan fijados; el flujo no se reusa hasta apagar la entrada.
- El procesador de imagen (PSYS) es cerrado y no se usa: la imagen la arma el servicio.

## Se toca libremente
Los textos del diario y de `describir`.

## No tocar sin revisar
- `tablas.rs` y `contrafuerte.rs#autenticar`.
- El orden de `parar`, `encender_entrada` y `encender_flujo`: es el que espera el firmware.

## Dónde tener más cuidado
El IPU6 tiene su propia MMU: cada memoria que vaya a tocar se fija en la del sistema y
además se mapea en la suya, y se vacía de la caché del procesador lo que se le escribe.

## Pruebas
No hay pruebas automáticas ni máquina de prueba con este aparato.

## Lo que falta
- C-PHY: los portátiles describen sus sensores sin decir el tipo de enlace y la fuente los
  toma siempre por D-PHY, así que no hay de dónde saber que un sensor va por C-PHY.
- El IPU8 no se ha visto en un aparato; su fuente avisa que los registros de energía son
  los del IPU7.5 sin confirmar.
- Chips sin arranque verificado (de ingeniería).
- Dos capturas a la vez no se han visto funcionar en un aparato.
- El ajuste de consumo del búfer interno (umbrales de despertar); solo se pide latencia
  corta mientras se captura.
- El generador de patrones de prueba.
