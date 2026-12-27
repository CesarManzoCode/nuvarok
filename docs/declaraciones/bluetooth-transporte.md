---
id: bluetooth-transporte
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/bluetooth-transporte
depende_de: [comun, biblioteca, controlador]
decisiones: [D-011, D-017, D-029, D-061]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores-comun/bluetooth-transporte/src/tres_hilos.rs#TresHilos
    huella: ""
    motivo: "Secuencias, acuses y reenvíos de H5 y BCSP: un número corrido repite o pierde paquetes sin avisar."
---

# bluetooth-transporte

## Qué hace y qué promete

Los transportes HCI comunes a los módulos de chip: USB, H4, H5 y BCSP
(`tres_hilos.rs`) y SDIO. Cada uno implementa `Enlace`, y `Adaptador<E>` lo
convierte en un `ControladorBluetooth`: preparación del chip (también al
recuperar y reanudar), voz, suspender y reanudar y retiro.

- **USB**: órdenes por control, eventos por interrupción, ACL e ISO por bulk,
  voz por los puntos isócronos de la interfaz siguiente, cuya alternativa fija
  el ancho.
- **UART**: el puerto va a 8 bits; H4 con control de flujo, H5 y BCSP con
  paridad par y sin él. La velocidad la dice el módulo.
- **SDIO**: la función estándar Type-A o Type-B.

Para la preparación de los chips: ayudas para mandar órdenes y esperar sucesos,
`vigilado` (un enlace que aparta los sucesos de fabricante y los volcados y los
convierte en avería), `energia` (las líneas GPIO que da el ACPI) y, en USB, el
modo de cargador de arranque (una orden por bulk y sucesos también por bulk).

## Se toca libremente
- Cuántas transferencias van en vuelo y sus tamaños.

## No tocar sin revisar
- Las secuencias de H5 y BCSP.

## Dónde tener más cuidado
- Lo que llega se vuelve a armar y se mide antes de entregarlo.

## Lo que falta
| Falta | Lo que contesta el código |
|---|---|
| Transporte PCIe común | cada fabricante usa uno propio: lo implementa su módulo sobre `Enlace` |
| Cambiar la paridad en H5 para un chip que no la use | siempre par |
| Canales propios de fabricante de BCSP | se descartan |
| Ritmo de la voz por USB | manda según llega; con 8 en vuelo contesta `Lleno` |

## Pruebas
Ninguna.
