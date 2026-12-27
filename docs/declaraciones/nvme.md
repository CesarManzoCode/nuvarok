---
id: nvme
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/nvme
depende_de: [biblioteca, controlador]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores-comun/nvme/src/ordenes.rs
    huella: ""
    motivo: "Las fichas de las órdenes: una terminación solo vale si su identificador trae la vuelta actual de la ficha, y la memoria de una orden vencida no se devuelve hasta que el controlador contestó, se detuvo o perdió el bus maestro. Soltarla antes deja que el SSD escriba por DMA en memoria ya entregada a otro."
---

# nvme

Controlador NVMe completo, sin saber por qué bus llega. Lo usan
[ctl-almacenamiento-nvme](ctl-almacenamiento-nvme.md) y los que tengan un NVMe detrás
(Intel VMD y RST). Investigación: [I-070](../investigacion/externa/I-070.md).

## Qué hace y qué promete

### Interfaz
- `Enlace`: lo que da el bus (registros, DMA, vectores, bus maestro, reinicio de la
  función). `EnlacePci` es el de un aparato PCI; otro bus implementa el suyo.
- `Nvme::abrir(enlace, rarezas, diario)` devuelve el `ControladorAlmacenamiento`.
- `Rarezas::de(fabricante, aparato)`; las del modelo las suma al identificarlo.

### Cómo trabaja
- **Colas**: una de administración y una de E/S por procesador, hasta 16 de 256
  entradas, con un vector por cola si alcanzan. Hasta 256 órdenes a la vez.
- **Datos**: PRP, o SGL si el aparato los admite y conviene.
- **Espacios de nombres**: cada uno es una unidad; la lista se vuelve a leer cuando el
  aparato avisa que cambió.
- **Metadatos**: con 8 bytes de protección los pone y los quita el controlador
  (`PRACT`); el servicio no los ve.
- **Memoria del equipo (HMB)**: la que pida, hasta 128 MiB.
- **Energía**: APST con los estados que declara; apagado ordenado al suspender y al
  soltar, que espera lo que el aparato pide (de 5 a 60 s). Suspendido no atiende: el
  servicio lo reanuda para escribir la hibernación.
- **Avisos** del aparato (salud, espacios, firmware): se leen y se cuentan.
- Descarte, ceros, salud, formato, saneado y firmware; los tres últimos por orden cruda.

### Errores
Un estado que se puede repetir se repite hasta 5 veces, con la demora que pide el
aparato. Una orden vencida se cancela con Abort; si en 5 s no terminó, se reinicia el
controlador y se repite lo que estaba en curso. Tres reinicios sin éxito, el último
con reinicio de la función, y se da por ausente. Un error del medio trae el sector,
sacado del registro de errores.

## Se toca libremente
Los textos, el tope de colas y de HMB, y agregar rarezas con su fuente en I-070.

## No tocar sin revisar
`ordenes.rs`: ver la zona protegida.

## Dónde tener más cuidado
- Leer registros, escanear espacios y reiniciar esperan al aparato: van en las tareas de
  `revisar`, no al recoger terminaciones.
- Quitarle la memoria de HMB exige que el aparato la haya soltado o esté detenido.

### Lo que falta
- **Varios caminos (multipath, ANA)**: usa el que ve y avisa que el espacio es compartido.
- **ZNS y clave-valor**: la unidad aparece `CAIDA`, con órdenes crudas solamente.
- **Metadatos que no sean 8 bytes de protección**: se rechaza con el motivo; se puede
  reformatear por orden cruda.
- **Página mínima mayor de 4 KiB**: `NoSoportado`.
- Colas en la memoria del aparato (CMB), memoria persistente (PMR) y órdenes combinadas.
- La alineación a franjas se informa en `optimo`, y no se parte según ella.
- Las rarezas atadas a una placa o a un firmware de portátil no se aplican.
- `sabe::ENCHUFABLE` no se anuncia: no se mira si la ranura admite quitarlo.

## Pruebas
Ninguna propia. Sin compilar ni probar (2026-12-25).
