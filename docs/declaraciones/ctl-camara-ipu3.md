---
id: ctl-camara-ipu3
tipo: declaracion
capa: pieza
codigo: usuario/controladores/camara/ipu3
depende_de: [controlador, camara, pci]
decisiones: [D-011, D-029, D-035]
errores: [E-314]
zonas_protegidas:
  - ruta: usuario/controladores/camara/ipu3/src/cio2.rs#arrancar_hardware
    huella: ""
    motivo: "Secuencia de arranque del receptor, cotejada con su fuente."
---

# ctl-camara-ipu3

Módulo de la familia `camara`: el receptor CSI-2 (CIO2, PCI 8086:9d32) de los portátiles
Intel de sexta y séptima generación. Investigación: [I-107](../investigacion/externa/I-107.md).

## Qué hace y qué promete
- Es un `Receptor` de cuatro puertos; uno captura a la vez.
- Entrega crudo de 10 bits empaquetado del IPU3 (64 bytes por 50 píxeles), hasta 4224×3136.
- Avisa la captura que no entrega cuadros en 4 s, con la cuenta de errores del receptor.
- Si el DMA no se detiene, los búferes se quedan fijados en vez de soltarse.

## Se toca libremente
Los textos del diario y de `describir`.

## No tocar sin revisar
- `cio2.rs#arrancar_hardware`: registros, valores y orden.

## Dónde tener más cuidado
El lugar de cada búfer en la tabla se calcula desde el puntero de lectura del DMA.

## Pruebas
No hay pruebas automáticas ni máquina de prueba con este aparato.

## Lo que falta
- El procesador de imagen (ImgU): la imagen se arma por programa en el servicio.
- Capturar dos sensores a la vez: el CIO2 tiene 20 canales de DMA, pero la única fuente
  que hay solo usa el 0, así que no se sabe cómo repartirlos. El segundo recibe un error.
