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
segmentos firmados, VSI, árbol del planificador de envío, reglas del conmutador (MAC, difusión, grupos, VLAN, promiscuo),
hasta 4 pares de colas con RSS, sumas, TSO, VLAN, tramas grandes, contadores, avisos de enlace, elegir velocidades
anunciadas, despertar.

## Se toca libremente
Máximo de filtros de grupo (64).

## No tocar sin revisar
Ninguna zona marcada todavía.

## Dónde tener más cuidado
El paquete DDP y sus largos vienen de un archivo: `ddp.rs` valida cada tramo. El planificador de envío se arma nodo a
nodo. `reparto.rs` escribe tablas del chip que comparten todos los puertos: solo con recursos pedidos al firmware, y se
deshace al parar.

## Pruebas
Ninguna: no se ha compilado ni probado en un chip. Los datos de hardware están cotejados según I-077.

## Lo que falta
- Elegir FEC: el rasgo de la familia `red` no tiene cómo pedirlo; queda en automático según el cable o módulo.
- Control de flujo de enlace: se deja como lo pone el firmware, con su tiempo de pausa; no se elige.
- Medio dúplex o apagar la autonegociación: NoSoportado (fijar velocidad deja un solo tipo anunciado).
- Reparto: solo IPv4 e IPv6, con puertos en TCP y UDP; no SCTP, IPsec ni reparto por cabecera interior de túneles.
- Modo de VLAN doble: no se activa (se queda el simple).
- DCB, RDMA, SR-IOV como función física, PTP, actualizar la NVM: nada.
- Sin el archivo DDP el módulo no arranca y el error lo nombra (no hay modo degradado).
- El paquete de linux-firmware trae firmas para E810/E82x (RSA2K) y E830; si no trae la del chip, el error lo dice.
