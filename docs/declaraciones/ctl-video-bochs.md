---
id: ctl-video-bochs
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/bochs
depende_de: [biblioteca, controlador, video-marco, comun-buses]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-video-bochs

Módulo de la familia `video`; lo común está en [video-marco](video-marco.md).
Investigación: [I-086](../investigacion/externa/I-086.md).

## Qué hace y qué promete
VGA estándar de QEMU y Bochs (1234:1111) por MMIO (BAR 2) o puertos DISPI, con EDID; Cirrus
GD5446 (1013:00b8). Restaura el modo de arranque.

## Dónde tener más cuidado
La Cirrus de verdad no tiene escrito su reloj de píxel: solo conserva el modo del firmware.

### Lo que falta
- Cirrus: sin reloj propio (en hardware real solo el modo del firmware, y si está en 32 bits),
  sin puntero ni motor de copia.
- Sin BAR de registros (stdvga sin BAR 2, Cirrus sin BAR 1) hacen falta los puertos fijos, que
  el servicio no entrega: se contesta con ese error.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
