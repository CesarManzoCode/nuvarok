---
id: ctl-camara-isp4
tipo: declaracion
capa: pieza
codigo: usuario/controladores/camara/isp4
depende_de: [controlador, camara, acpi]
decisiones: [D-011, D-029, D-035]
errores: [E-314]
zonas_protegidas:
  - ruta: usuario/controladores/camara/isp4/src/isp.rs
    huella: ""
    motivo: "Forma de los mensajes, reparto de los anillos y orden de arranque del firmware del ISP."
---

# ctl-camara-isp4

Módulo de la familia `camara` para la cámara integrada de los equipos AMD con ISP4
(sensor `OMNI5C10` del ACPI). Investigación: [I-107](../investigacion/externa/I-107.md).

## Qué hace y qué promete
- El sensor y el PHY los maneja el firmware del ISP; el módulo solo le habla a él, por
  anillos de órdenes y respuestas en memoria.
- NV12 y YUY2 en diez tamaños de 640×360 a 2888×1808, a 30 cuadros por segundo. El ISP
  escribe directamente en los búferes del servicio; con menos de cuatro añade propios.
- Enciende el ISP al empezar a capturar y lo apaga al detener y al dormir.
- Lo que es de la gráfica (registros, memoria en la GTT, corriente, firmware, módulo del
  sensor) llega por `PuertaIsp`, de la familia `camara`. La ofrece el servicio
  [video](video.md) por un canal (`controlador::remoto::isp`) que `sistema` le da solo a
  `camara` al levantar. Sin ella, iniciar una captura dice por qué no hay cámara.
- Si el firmware rechaza una orden o pasan 3 s sin cuadros, se corta y el fallo lleva lo
  último de su diario.

## Lo que falta
- El controlador de video de AMD no implementa todavía `con_puerta_isp`: `video` contesta
  que no hay ISP. La parte de la gráfica está escrita en `controladores/video/amdgpu/src/isp.rs`
  y sin enganchar. Para engancharla: que el módulo maneje un chip con ISP4 (hoy solo Cezanne,
  que no lo tiene), lo incluya, sume el firmware y su pieza del PSP (16), deje fijar memoria
  ajena para DMA e implemente `quiere_gpio`, `dar_gpio` y `con_puerta_isp`.
- La ruta del controlador de la línea del sensor se da por `\_SB.GPIO`, sin comprobar en un
  equipo con ISP4.
- Si `video` se reinicia, o el equipo arranca sin `sistema`, no hay quien dé la puerta.
- El firmware se consulta cada 5 ms en vez de atender sus interrupciones.
- Controles de imagen (brillo, exposición): no hay órdenes conocidas para ellos.
- Volver a arrancar el firmware tras un fallo sin apagar y encender.

## Se toca libremente
Los textos del diario y de `describir`.

## No tocar sin revisar
`isp.rs` (arriba).

## Pruebas
Ninguna: sin compilar ni probar en hardware.
