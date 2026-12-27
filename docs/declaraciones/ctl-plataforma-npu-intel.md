---
id: ctl-plataforma-npu-intel
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/npu-intel
depende_de: [controlador, biblioteca]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-npu-intel

La NPU de Intel (VPU 37xx, 40xx y 50xx). Investigación: [I-118](../investigacion/externa/I-118.md).

## Qué hace y qué promete
PCI `8086:7d1d` y `ad1d` (37xx), `643e` (40xx), `b03e` y `fd3e` (50xx). Firmware `intel/vpu/vpu_{37xx,40xx,50xx}_{v1,v0.0}.bin`.

- Arranca el firmware, habla IPC y JSM, da a cada contexto su espacio en la MMU y sus colas; el firmware planifica.
- El programa compilado lo trae el cliente: el controlador da memoria, lo encola y avisa su fin (orden `Enviar`).
- Duerme (D0i3) tras un segundo sin trabajos; un latido que no avanza la reinicia (tres veces en un minuto y queda rota).
- Al suspender espera dos segundos a lo que corre y lo demás falla; al reanudar arranca de cero.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
- Las órdenes y secuencias son las del aparato (I-118): no cambiarlas sin la fuente.

## Dónde tener más cuidado
- Los registros y las estructuras de IPC cambian entre generaciones (`equipo.rs`, `fw.rs`, `ipc.rs`).

## Pruebas
Ninguna: nada se compiló ni se probó, ni con el aparato.

## Lo que falta
- Órdenes por columnas (`Ejecutar`): no son de esta NPU y contestan `NoSoportado`.
- Probarlo con la NPU.
