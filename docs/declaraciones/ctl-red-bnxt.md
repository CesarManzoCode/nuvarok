---
id: ctl-red-bnxt
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/bnxt
depende_de: [controlador, comun-broadcom]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-red-bnxt

## Qué hace y qué promete
Broadcom NetXtreme-C/E: BCM573xx, 574xx, 588xx (fase 4), 575xx (fase 5) y 576xx
(fase 7), funciones físicas y virtuales. Todo se pide al firmware por HWRM.
Exige MSI-X; hasta 8 pares de colas con reparto por direcciones y puertos,
sumas, TSO (hasta 57344 bytes), VLAN, filtros (16 grupos y 4 direcciones más),
tramas de 9500, contadores del chip, enlace, despertar con paquete mágico si la
función lo admite, reinicio si un envío queda 5 s parado, si el firmware avisa o
deja de contestar, suspender, reanudar y desconexión. En las fases 5 y 7 la
función física entrega la memoria de contexto. Hardware cotejado: I-079.

## Se toca libremente
`main.rs`, `fisico.rs`.

## No tocar sin revisar
`colas.rs` (`bajar`): si el firmware no contesta, la memoria de las colas no se
devuelve porque el chip puede seguir escribiendo en ella.

## Dónde tener más cuidado
`respaldo.rs` y los desplazamientos de cada orden HWRM. Un solo hilo; nunca se
probó con hardware real.

## Lo que falta
- Anillos de agregación y GRO/LRO, moderación de interrupciones, varias
  prioridades de envío: no están.
- Tarjetas con velocidades solo en los campos nuevos (PAM4): anunciar un
  subconjunto o fijar velocidad contesta `NoSoportado`; negociar todo funciona.
- Función virtual: elegir velocidad contesta `NoSoportado`.
- Crear funciones virtuales desde la física y atender sus órdenes: no está.
- RDMA, recuperación de firmware coordinada entre puertos y registro de fallos
  del firmware: no están; ante un reinicio avisado se vuelve a tomar la función.
- Despertar al aparecer el enlace: `NoSoportado`.

## Pruebas
No tiene.
