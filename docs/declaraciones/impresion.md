---
id: impresion
tipo: declaracion
capa: pieza
codigo: usuario/impresion
depende_de: [controlador, biblioteca, administrador, red, cripto, paquetes, archivos, buses, impresion-formatos, rasterizar]
decisiones: [D-017, D-021, D-029, D-035, D-054, D-061]
errores: [E-314, E-432]
zonas_protegidas:
  - ruta: usuario/impresion/src/flujo.rs#TlsFlujo
    huella: ""
    motivo: "No se manda nada a un equipo por TLS si su certificado no es el que se fijó."
---

# impresion

## Qué hace y qué promete
`impresion.elf`: impresoras y escáneres. Arranca cuando hay una impresora USB o
cuando un programa lo pide (`sistema.canal(sesion::IMPRESION)`).

- **Impresoras**: USB (módulos `ctl-impresion-*`), de puerto paralelo (el
  puerto lo presta [buses](buses.md) y se toma solo mientras se usa), halladas
  en la red (mDNS y WS-Discovery) o agregadas con su dirección: IPP 1.1 y 2.x (IPP Everywhere,
  AirPrint), IPPS, LPD, puerto 9100. Colas por impresora, un trabajo a la vez,
  cancelar, predeterminada, papel, color, dúplex, calidad, copias y estado.
- **Dibujo por programa**: PDF, PostScript, JPEG, PNG y texto que la impresora
  no entiende se dibujan con [rasterizar](rasterizar.md) y se le mandan como
  páginas. Lo que no salió como debía queda en la línea del trabajo.
- **Estado**: por IPP, por las líneas del puerto y, por el mismo camino de los
  trabajos, con PJL, `~HS` de ZPL o `DLE EOT` de ESC/POS; no se pregunta
  mientras hay un trabajo imprimiendo.
- **Usuario y contraseña** (`ajustar … usuario= clave=`): HTTP Basic y Digest
  en IPP, eSCL y WSD, y la autorización de SANE.
- **Lo que recuerda** (`guardado`): impresoras agregadas, opciones, huellas,
  contraseñas, predeterminada y la cola, cifrado en `/sistema/impresion` con
  una llave que solo lee el dueño. Se escribe al cambiar, no al apagar. La
  conexión con `archivos` la da [sistema](sistema.md) (`ALMACEN`).
- **Escáneres**: eSCL (red y USB), WSD y SANE por red (cliente, hallado por anuncio o agregado). Plana,
  alimentador de una o dos caras, color, gris o blanco y negro, resolución y
  vista previa. Las páginas quedan en memoria hasta `descartar`.
- **Protocolo** (`protocolo`): órdenes de texto (`ayuda` las lista), el documento
  por trozos y las páginas escaneadas por trozos. `Cliente` lo envuelve.
- Lo que tarda va en hilos aparte: el bucle sigue atendiendo módulos, clientes y
  energía.
- TLS: vale solo el certificado fijado con `ajustar <nombre> huella=`; sin él
  se rechaza y se muestra la huella que mandó.

## Se toca libremente
Órdenes y textos, `ordenar` y `de_identificacion` (lenguajes), plazos y topes.

## No tocar sin revisar
`TlsFlujo::conectar` hace el saludo sin juzgar al servidor y compara la huella
antes de devolver la conexión: si se devuelve antes de comparar, se imprime o se
escanea contra cualquiera que conteste.

## Dónde tener más cuidado
- Todo lo de la red (DNS, IPP, HTTP, XML, SANE, LPD) es dato ajeno: largos,
  profundidades y totales tienen tope.
- Un canal USB lo usa un hilo a la vez (`Enlace::ocupar`); el bucle atiende sus
  avisos y despierta a quien espera.
- Un documento sin terminar se abandona al cerrarse la conexión que lo mandaba.
- Dos cosas solo las da quien arrancó el servicio: el almacén y la conexión con
  `buses`.

## Lo que falta
- Un PDF cifrado con AES-256, JBIG2, JPEG 2000 y lo demás que
  [rasterizar](rasterizar.md) no dibuja. Un documento en otro formato que la
  impresora no admita falla diciendo qué admite.
- Sin estado de tinta ni atasco donde el camino no lo informa (LPD según el
  servidor; puerto 9100 y USB solo en lo que su lenguaje conteste).
- Los puertos paralelo se conocen cuando `sistema` entrega la conexión, que es
  al abrir un programa la impresión; una impresora sin identificación IEEE 1284
  solo aparece si está en línea, y hay que decirle su lenguaje con `ajustar`.
  La lectura de su estado negocia el modo nibble y no se probó.
- El diálogo de impresión no deja elegir páginas ni calidad, ni muestra vista
  previa; la ventana escanea sin vista previa.

## Pruebas
Ninguna: escrito, sin compilar ni probar contra un equipo (2026-12-27).
