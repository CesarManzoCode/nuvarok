---
id: ctl-red-ice
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/ice
depende_de: [controlador, intel-ethernet]
decisiones: [D-011, D-035]
errores: []
zonas_protegidas: []
---

# ctl-red-ice

## Qué hace y qué promete
E810, E822, E823 y E830. Reinicio, cola de administración, carga del paquete DDP de `intel/ice/ddp/ice.pkg` por sus
segmentos firmados, VSI, rama del planificador de envío, reglas del conmutador (MAC, difusión, grupos, VLAN, promiscuo),
sumas, TSO, VLAN, tramas grandes, contadores, avisos de enlace.

## Se toca libremente
Máximo de filtros de grupo (64).

## No tocar sin revisar
Ninguna zona marcada todavía.

## Dónde tener más cuidado
El paquete DDP y sus largos vienen de un archivo: `ddp.rs` valida cada tramo. El planificador de envío se arma nodo a nodo.

## Pruebas
Ninguna: no se ha compilado ni probado en un chip. Los datos de hardware están cotejados según I-077.

## Lo que falta
- Un solo par de colas: RSS y varias colas necesitan programar las tablas de reparto del chip (perfiles sobre el paquete
  DDP), que no está hecho; `capacidades` dice 1.
- Elegir velocidad o FEC: NoSoportado; el enlace queda con la configuración del firmware.
- Modo de VLAN doble: no se activa (se queda el simple).
- Despertar al equipo: NoSoportado.
- DCB, RDMA, SR-IOV como función física, PTP, actualizar la NVM: nada.
- Sin el archivo DDP el módulo no arranca y el error lo nombra (no hay modo degradado).
- El paquete de linux-firmware trae firmas para E810/E82x (RSA2K) y E830; si no trae la del chip, el error lo dice.
