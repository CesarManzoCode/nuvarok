---
id: hda-comun
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/hda
depende_de: [biblioteca, controlador, codec-hda]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: [E-189, E-190]
zonas_protegidas:
  - ruta: usuario/controladores-comun/hda/src/controlador_hda.rs#reiniciar
    huella: ""
    motivo: "Orden de reinicio del controlador: CORB, RIRB e interrupciones apagados, CRST en 0 y esperar a que lea 0, CRST en 1 y esperar a que lea 1, esperar a los códecs (STATESTS) y recién entonces encender UNSOL. Cambiar el orden deja códecs sin avisar o respuestas que llegan a un CORB y un RIRB que todavía no están armados."
  - ruta: usuario/controladores-comun/hda/src/flujo.rs#actualizar
    huella: ""
    motivo: "Mantiene la posición del DMA, cuenta los vacíos, pone a cero lo ya sonado (detrás de la guarda), devuelve la escritura delante del DMA en un límite de cuadro tras un vacío y detecta el DMA atascado. Si se limpia delante de la guarda se pisa lo que el FIFO del controlador todavía está trayendo; si no se limpia, un cliente atrasado produce un eco del búfer; si la escritura queda en medio de un cuadro, los canales se cruzan (E-190)."
  - ruta: usuario/controladores-comun/hda/src/memoria_dma.rs#vaciar_cache
    huella: ""
    motivo: "El DMA del controlador no se supone coherente con la caché del procesador (el aparato puede ir sin espionaje): lo que se escribe para el aparato se vacía de la caché después, y lo que el aparato escribió se invalida antes de leerlo. Quitarlo hace que el aparato lea muestras viejas o que se lea una respuesta vieja del RIRB."
---

# hda-comun

El controlador HD Audio que comparten [ctl-sonido-hda](ctl-sonido-hda.md) y
[ctl-sonido-intel-dsp](ctl-sonido-intel-dsp.md): registros, CORB y RIRB,
interrupción, flujos con DMA, rarezas y lo que ve de él el módulo de un códec.
Qué promete cada parte está en [ctl-sonido-hda](ctl-sonido-hda.md). La tarjeta
de la familia la pone cada módulo.

## Se toca libremente
Tamaño y cantidad de fragmentos, plazos, textos y la tabla de rarezas (con su
fuente).

## No tocar sin revisar
Las tres zonas de arriba.

## Dónde tener más cuidado
Es el camino del sonido que ya funciona en la máquina de César: un cambio aquí
lo alcanza.

## Lo que falta
Lo de [ctl-sonido-hda](ctl-sonido-hda.md).

## Pruebas
Las de [sonido](sonido.md): la sección «sonido (HD Audio)» de `inicio`.
