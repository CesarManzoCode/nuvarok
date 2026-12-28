---
id: sof
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/sof
depende_de: [biblioteca, controlador]
decisiones: [D-011, D-029, D-035]
errores: [E-314]
zonas_protegidas: []
---

# sof

## Qué hace y qué promete

Lo de *Sound Open Firmware* que no depende del fabricante del DSP: lectura de las
imágenes de firmware (`firmware`), de la topología `.tplg` (`tplg`, `tokens`),
los mensajes de IPC 3 (`ipc3`) e IPC 4 (`ipc4`) sobre el transporte que pone la
plataforma (`buzon`) y el `motor` que arma y desarma tuberías, fija volumen y
prepara la tabla de páginas de cada PCM. La plataforma (Intel; AMD) pone el
arranque del DSP, los buzones, el DMA y la configuración de sus enlaces.

Un archivo mal formado devuelve un fallo; nada del archivo se usa sin comprobar
su tamaño. Fuentes: [I-111](../investigacion/externa/I-111.md).

## Se toca libremente
Textos de fallos y notas.

## No tocar sin revisar
Sin zonas protegidas todavía.

## Dónde tener más cuidado
El tamaño y el orden de los campos de los mensajes IPC: el firmware no perdona un
desplazamiento. El orden de armado de las tuberías (componentes, conexiones,
completar) y el inverso al deshacer.

## Lo que falta
- Procesos de topología que no son EQFIR, EQIIR, DCBLOCK ni DEMUX (palabra
  clave, micrófonos en arreglo): `NoSoportado` con su nombre; ese PCM no se abre.
- Los de EQ y DC se crean sin datos de configuración (usan los suyos).
- Cargar coeficientes y controles de la topología que no sean volumen y silencio.
- Descarga de audio comprimido y detección de palabra clave.
- Un componente o DAI que la plataforma no declara contesta `NoSoportado`.

## Pruebas
No tiene. Sin compilar ni probar; falta el paquete `sof-firmware` en la máquina.
