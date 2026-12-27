---
id: impresion
tipo: declaracion
capa: pieza
codigo: usuario/impresion
depende_de: [controlador, biblioteca, administrador, red, cripto, paquetes, impresion-formatos]
decisiones: [D-017, D-021, D-029, D-035, D-054, D-061]
errores: [E-314]
zonas_protegidas:
  - ruta: usuario/impresion/src/flujo.rs#TlsFlujo
    huella: ""
    motivo: "No se manda nada a un equipo por TLS si su certificado no es el que se fijó."
---

# impresion

## Qué hace y qué promete
`impresion.elf`: impresoras y escáneres. Arranca cuando hay una impresora USB o
cuando un programa lo pide (`sistema.canal(sesion::IMPRESION)`).

- **Impresoras**: USB (módulos `ctl-impresion-*`), halladas en la red (mDNS y
  WS-Discovery) o agregadas con su dirección: IPP 1.1 y 2.x (IPP Everywhere,
  AirPrint), IPPS, LPD, puerto 9100. Colas por impresora, un trabajo a la vez,
  cancelar, predeterminada, papel, color, dúplex, calidad, copias y estado.
- **Escáneres**: eSCL (red y USB), WSD y SANE por red (cliente). Plana,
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

## Lo que falta
- Impresora por el puerto paralelo: el puerto lo maneja la familia `periferico`
  (`PuertoParalelo`) y este servicio no lo pide; no aparece como impresora.
- No hay quien dibuje PDF ni PostScript, ni decodifique imágenes: un PDF, JPEG o
  PNG solo se imprime donde la impresora lo entiende; si no, el trabajo falla
  diciendo qué admite. Para lo demás hay que mandar `formato=pixeles`.
- Texto en impresoras sin letras propias (PWG, Apple Raster, PCL XL, EPL): falla
  pidiendo una imagen.
- Impresoras agregadas, predeterminada, opciones y huellas no se guardan: se
  pierden al apagar. La cola está en memoria, no en disco.
- Un servidor SANE no se descubre: se agrega con `agregar sane://equipo`.
- Sin usuario ni contraseña en IPP, HTTP, eSCL, WSD y SANE: un equipo que la pida
  contesta su error y se muestra.
- Sin estado de tinta ni atasco donde el camino no lo informa (puerto 9100, LPD
  según el servidor, USB sin IPP: solo papel, selección y error del puerto).
- No se leen las respuestas de estado de PJL, ZPL ni ESC/POS.
- El escritorio no tiene diálogo de impresión ni de escaneo.

## Pruebas
Ninguna: sin probar en una máquina real ni contra un equipo.
