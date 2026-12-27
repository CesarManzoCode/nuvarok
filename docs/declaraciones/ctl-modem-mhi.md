---
id: ctl-modem-mhi
tipo: declaracion
capa: pieza
codigo: usuario/controladores/modem/mhi
depende_de: [controlador, biblioteca, modem]
decisiones: [D-011, D-031, D-035]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores/modem/mhi/src/mhi.rs
    huella: ""
    motivo: "Anillos que el aparato escribe en la memoria del equipo: antes de soltarlos hay que parar el MHI."
---

# ctl-modem-mhi

## Qué hace y qué promete
Módems Qualcomm SDX por PCIe: pone en marcha el MHI, abre los canales de control (MBIM o
QMI según el aparato), AT e IP, los duerme (M3) y los vuelve a arrancar si se caen, hasta
tres veces. Al que está en la ROM esperando cargador (SDX55, 65 y 75) se lo sube desde
`/usr/lib/firmware/qcom/`; si el archivo no está, se dice cuál falta. Fuentes en [I-106](../investigacion/externa/I-106.md).

## Se toca libremente
Mensajes y textos.

## No tocar sin revisar
El orden de parada antes de soltar la memoria.

## Dónde tener más cuidado
Punteros e identificadores de los anillos de eventos vienen del aparato.

## Lo que falta
- Que no se ha compilado ni probado.
- Subir el sistema completo (AMSS, por BHIe) o grabar la memoria del módem: solo se sube
  el primer cargador al que está esperando en la ROM.
- El canal de diagnóstico y el de firmware.

## Pruebas
No tiene.
