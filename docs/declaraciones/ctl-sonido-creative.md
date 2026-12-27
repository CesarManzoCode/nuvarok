---
id: ctl-sonido-creative
tipo: declaracion
capa: pieza
codigo: usuario/controladores/sonido/creative
depende_de: [biblioteca, controlador, codec-hda]
decisiones: [D-011, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-sonido-creative

Módulo de la familia `sonido` para los códecs HD Audio de Creative (`1102`):
CA0110 (X-Fi) y CA0132 (Sound Core3D). Lo que no se nombra aquí (rutas, presencia, volumen, ahorro de los conversores, reanudación) es de [codec-hda](codec-hda.md). Investigación: [I-110](../investigacion/externa/I-110.md).

## Qué hace y qué promete
- CA0110 y demás: genérico con EAPD.
- CA0132 **sin su DSP**: arranque del chip, el sonido directo a sus conversores,
  arreglos de pines por equipo y, en portátiles, cambio entre altavoces y
  audífonos por sus selecciones de EAPD.

## Se toca libremente
Los textos, los plazos y las tablas (datos); cada dato con su fuente.

## No tocar sin revisar
Ninguna zona protegida propia. El tope de 0 dB es de
[codec-hda](codec-hda.md).

## Dónde tener más cuidado
Sin compilar ni probar en ninguna máquina.
`datos.rs` sale de un programa: no se edita a mano.

### Lo que falta
- Cargar el programa del DSP y sus efectos: `CodecHda` no tiene DMA y haría
  falta además el archivo de firmware.
- Tarjetas de sobremesa (Sound Blaster Z, ZxR, Recon3D, AE-5, AE-7, Recon3Di):
  su salida se enruta por registros del BAR PCI y líneas GPIO que el módulo de
  códec no alcanza; puede que no se oigan, y el informe lo dice.

## Pruebas
Las de [sonido](sonido.md): la sección «sonido (HD Audio)» de `inicio`. No hay
pruebas propias.
