---
id: ctl-sonido-hda
tipo: declaracion
capa: pieza
codigo: usuario/controladores/sonido/hda
depende_de: [comun, biblioteca, controlador, codec-hda, hda-comun]
decisiones: [D-011, D-021, D-029, D-035, D-045, D-061]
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

# ctl-sonido-hda

Módulo de la familia `sonido`: el controlador de HD Audio (especificación 1.0a)
de cualquier fabricante, por su clase PCI (0x04, 0x03). Lo usa
[sonido](sonido.md). Del controlador (`controlador_hda.rs`, `enlace.rs`,
`flujo.rs`, `memoria_dma.rs`, `rarezas.rs`, `registros.rs`) se ocupa
[hda-comun](hda-comun.md); aquí queda la tarjeta. Los códecs son de [codec-hda](codec-hda.md) o de módulos
propios. Investigación: [I-029](../investigacion/externa/I-029.md),
[I-074](../investigacion/externa/I-074.md).

## Qué hace y qué promete
- **Arranque** (`controlador_hda.rs`): mapea el BAR 0, arma su dominio DMA,
  enciende el bus maestro, reinicia (CRST) y espera a los códecs (STATESTS,
  hasta 150 ms), arma CORB y RIRB (256 entradas si se ofrece), pide MSI o, si
  no, INTx (sin ninguna, se sondea), prueba un verbo y, si el CORB no responde,
  usa el comando inmediato (`ICOI`/`ICII`).
- **Códecs** (`enlace.rs`): cada dirección presente es un hijo, con el
  identificador, subsistema y revisión del códec; lo que recibe el módulo del
  códec es `buses::hda::CodecHda`. Para los que no tienen módulo da el genérico.
  Las respuestas no solicitadas van a quien las pidió por esa dirección.
- **Amplificadores sueltos** (`tarjeta.rs#puerto_para`): los CS35L del ACPI se
  declaran cableados al primer códec analógico (no HDMI) de la tarjeta.
- **Flujos** (`tarjeta.rs`, `flujo.rs`): descriptores de salida para salidas; los
  de entrada y, si no quedan, los bidireccionales para capturas. Una página de
  BDL y un anillo de ocho fragmentos de unos 20 ms cada uno sea cual sea el
  formato ([E-189](../errores/E-189.md)), múltiplos de 128 y de un cuadro, con
  interrupción por fragmento. Si el DMA no avanza en 150 ms el flujo se detiene
  y la avería lleva los registros del descriptor.
- **Rarezas** (`rarezas.rs`, por identificador PCI): algunos NVIDIA sin MSI; el
  MCP78 de NVIDIA y la Creative Audigy FX sin DMA de 64 bits; los Intel se ponen
  en la clase de tráfico 0 (`TCSEL`). Ninguna alcanza a los controladores de AMD
  ni de la gráfica Radeon de la máquina de César.
- **Energía** (`controlador_hda.rs#retomar`, `flujo.rs#reprogramar`): al dormir
  detiene los flujos que corren. Al reanudar comprueba `GCTL.CRST`, CORB, RIRB
  e `INTCTL.GIE`; si lo conserva, solo pide otra interrupción; si no, reinicia,
  exige los mismos códecs en `STATESTS`, reprograma cada flujo y deja al
  comienzo del anillo lo que faltaba por sonar. `continuar` arranca lo que
  corría. Las interrupciones entran cuando el servicio ya tiene los códecs
  (`unidos`, o `reprogramar` al reanudar). Un verbo en vuelo cuando se pierde la configuración falla con la
  causa; un flujo que corría y ya no tiene `RUN` se marca interrumpido y espera
  a `REANUDADO`, si el servicio dijo que los oye.
- **Al soltarlo** deja el aparato sin DMA ni interrupciones y con el bus maestro
  apagado.

## Se toca libremente
El tamaño y la cantidad de fragmentos, los plazos, los textos y la tabla de
rarezas (con su fuente).

## No tocar sin revisar
- `controlador_hda.rs#reiniciar`: el orden del reinicio.
- `flujo.rs#actualizar`: posición, guarda, limpieza, alineación tras un vacío y
  atasco.
- `memoria_dma.rs#vaciar_cache`: la coherencia de la caché con el DMA.

## Dónde tener más cuidado
- Cargado como módulo no está probado en la máquina real.
- Que `SDnLPIB` sea fiable en los dos controladores de la máquina de César no
  está comprobado.
- El controlador se comparte entre la tarjeta y sus códecs con un candado; un
  códec solo puede usarse mientras la tarjeta viva.

### Lo que falta
- El controlador de la pantalla de Haswell y Broadwell recibe por la puerta de
  [sonido](sonido.md) el reloj de pantalla y ajusta EM4 y EM5 (2026-12-28, sin compilar ni
  probar). Sin la puerta queda lo que dejó el firmware.
- Ahorro de energía del controlador (contesta que no está soportado).
- La memoria de DMA por debajo de 4 GiB para los que no hacen 64 bits depende de
  lo que dé el núcleo: si cae arriba, falla con la causa.
- Posición por el búfer de posiciones de DMA; solo `SDnLPIB`.
- Los registros de espionaje de ATI, AMD y NVIDIA no se tocan: la caché se vacía
  a mano.
- El amplificador o el DSP propios de algunas tarjetas (por ejemplo, Creative)
  necesitan su módulo de códec.

## Pruebas
Las de [sonido](sonido.md): la sección «sonido (HD Audio)» de `inicio`.
