---
id: ctl-entrada-apple-spi
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/apple-spi
depende_de: [biblioteca, controlador, tactil]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-apple-spi

Módulo de la familia `entrada` ([entrada](entrada.md)): teclado y panel por SPI de los MacBook de 2015 a 2017 (`APP000D`). Investigación: [I-120](../investigacion/externa/I-120.md).

## Qué hace y qué promete
- Paquetes de 256 bytes con CRC-16; teclado con Fn para suprimir, insertar y
  navegar, luz de mayúsculas, panel con su tamaño según el modelo.

## Lo que falta
- Apple avisa por GPE y el aviso de un aparato SPI solo sale de su `_CRS`: se
  consulta. El aparato lo publica [buses](buses.md) por su `_DSM`.
- Las funciones de la fila superior y la luz del teclado no están.

## Pruebas
Sin pruebas automáticas; no se ha probado con el aparato.
