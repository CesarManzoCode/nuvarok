---
id: video-flujo
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/video-flujo
depende_de: []
decisiones: [D-011, D-017, D-029, D-035]
errores: []
zonas_protegidas: []
---

# video-flujo

Biblioteca para los módulos de gráficas: lee y escribe las cabeceras de los flujos H.264, H.265, VP9 y
AV1. Los motores de video reciben ya leído lo que aquí se saca. Nada depende de un fabricante. La usan
[ctl-video-amdgpu](ctl-video-amdgpu.md), [ctl-video-radeon-gcn](ctl-video-radeon-gcn.md) y
[ctl-video-intel-gen4](ctl-video-intel-gen4.md). Investigación: [I-124](../investigacion/externa/I-124.md).

## Qué hace y qué promete
- `h264`, `h265`, `vp9`, `av1`: un `Flujo` por sesión; se le dan los bytes de un cuadro, con sus
  cabeceras, y devuelve lo que el decodificador necesita. Recuerda los juegos de parámetros y el estado
  que un cuadro hereda de los anteriores.
- `escritura`: las cabeceras de secuencia de un flujo codificado por un motor que solo escribe los
  cuadros (SPS y PPS de H.264; VPS, SPS y PPS de H.265; el OBU de secuencia de AV1).
- `bits`: lector y escritor de bits, unidades NAL y bytes de escape.
- `Huecos`: reparte los huecos de imágenes de referencia entre los búferes del cliente.
- Los datos vienen de fuera: todo se comprueba antes de usarse y lo que no se entiende devuelve su
  motivo, sin pánico.

## Se toca libremente
Agregar normas o campos.

## No tocar sin revisar
Sin zonas protegidas.

## Dónde tener más cuidado
- Un cambio de lo que devuelven las cabeceras se revisa en todos los módulos que la usan.
- `escritura` tiene que decir exactamente lo que el motor produce: si un módulo codifica con otra forma,
  se agrega a `Forma`, no se escribe una copia.

### Lo que falta
- No se ha compilado ni probado.
- H.264 con rebanadas partidas o entrelazado por campos: se rechaza con su motivo.

## Pruebas
No tiene.
