---
id: comun-periferico
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/periferico
depende_de: [controlador, biblioteca, anfitrion]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314]
zonas_protegidas: []
---

# comun-periferico

## Qué hace y qué promete

Lo que comparten los módulos de la familia `periferico` (de [buses](buses.md)).

| Archivo | Para qué |
|---|---|
| `usb` | transferencias encoladas entre el hilo del servicio y los de los clientes (`Usb`, `Entrada`, `Salida`), bulk y reglas por lista de identificadores |
| `serie` | el puerto serie sobre USB: cada chip implementa `Chip` y `armar` hace el controlador, con uno o varios puertos. Los chips que meten en cada transferencia su encabezado con largo usan `enmarcar_trozo`, y los que reparten varios puertos por un punto, `repartir` |
| `uart` | registros y bits de la 16550 |
| `motor` | una 16550 y sus descendientes tocada por registros: detección, FIFO, RS-485, interrupción o sondeo |
| `placa` | dónde están las UART de las tarjetas PCI y su interrupción |

- Los avisos llegan al hilo del servicio (`atender`); quien lee o escribe espera en su hilo.
  El cerrojo del aparato dura una llamada.
- Los avisos no se reparten mientras corre `iniciar`: lo que un módulo pregunta al
  arrancar va por llamadas con espera.
- Abrir un puerto de placa despierta al servicio con un aviso propio para que arme su
  temporizador de sondeo.

Investigación: [I-109](../investigacion/externa/I-109.md).

## Se toca libremente
Plazos, tamaños de cola y número de transferencias.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- `Entrada::parar` cancela lo que hay en vuelo; un paquete que llegaba en ese instante se pierde.
- Una función la tiene un programa a la vez; el controlador puede irse con hilos esperando:
  toda espera termina con `Ausente` al retirarse.

### Lo que falta
- Nada se compiló ni se probó.
- Nada más propio.

## Pruebas
Ninguna propia.
