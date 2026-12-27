---
id: ctl-buses-virtio-pci
tipo: declaracion
capa: pieza
codigo: usuario/controladores/buses/virtio-pci/
depende_de: [biblioteca, controlador, controladores-comun/buses]
decisiones: [D-011, D-021, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-buses-virtio-pci

## Qué hace y qué promete
El transporte virtio sobre PCI (virtio 1.3, 4.1). Toma las funciones `1af4:1000`–`107f` y ofrece cada una como `AparatoVirtio`, que el controlador de su tipo recibe del administrador. Fuentes: [I-084](../investigacion/externa/I-084.md).

- Moderno (capacidades de fabricante), de transición y antiguo (puertos en el BAR 0).
- MSI-X (un vector para la configuración y uno por cola mientras alcancen) o línea INTx.
- DMA: si el aparato no ofrece `ACCESS_PLATFORM`, el dominio sin traducción (el anfitrión usa direcciones físicas); si lo ofrece o no hay dominio directo, el del aparato.
- No reinicia el aparato al arrancar: una gráfica virtio conserva la pantalla del firmware hasta que su controlador la toma.
- Reinicio de una sola cola (`reiniciar_cola`), solo moderno y con `RING_RESET` aceptada.

## Se toca libremente
Los topes (`MAX_VECTORES`, `MAX_COLAS`).

## No tocar sin revisar
- La elección del dominio de DMA: con el equivocado el aparato escribe donde no debe o no llega a la memoria.
- No reiniciar en `iniciar`.

## Dónde tener más cuidado
- Cuando las colas comparten vector o línea, solo llega el número de aviso de la primera que lo pidió: el controlador del tipo revisa todas sus colas ante cualquier aviso.
- En el antiguo, la configuración propia se corre 4 bytes al encender MSI-X.
- Los desplazamientos de las capacidades los dice el aparato: se comprueban contra el BAR antes de mapear.

## Lo que falta
- `VIRTIO_F_NOTIFICATION_DATA` y las regiones de memoria compartida: no se usan.
- La capacidad de acceso por configuración PCI (tipo 5) y la de datos de fabricante: no hacen falta.
- Suspender no hace nada en el transporte; lo hace el controlador de cada tipo.

## Pruebas
Ninguna: hace falta un anfitrión virtio.
