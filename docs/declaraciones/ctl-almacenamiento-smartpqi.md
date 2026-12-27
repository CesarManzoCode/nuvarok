---
id: ctl-almacenamiento-smartpqi
tipo: declaracion
capa: pieza
codigo: usuario/controladores/almacenamiento/smartpqi
depende_de: [controlador, hba, scsi]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-almacenamiento-smartpqi

## Qué hace y qué promete
Adaptec SmartHBA/SmartRAID y HPE Gen10 en adelante (PQI): arranque por SIS,
colas de administración y de trabajo, SGL encadenado, volúmenes y discos,
sucesos, altas y bajas, órdenes crudas y SMART, reinicio de unidad (LUN reset)
y de controlador, latido, vaciado de caché, suspender, reanudar y apagado.

## Se toca libremente
Textos y descripción.

## No tocar sin revisar
`registros.rs` y el cambio entre los modos SIS y PQI en `adaptador.rs`.

## Dónde tener más cuidado
Los índices de las colas y las respuestas, que escribe el aparato.

## Pruebas
No tiene pruebas propias ni se ha compilado ni probado contra el hardware. Los
datos del hardware están cotejados con las fuentes que anota I-101.

## Lo que falta
- El camino directo (AIO y RAID bypass): todo va por el camino RAID.
- Las capacidades opcionales del firmware no se activan.
- Los sucesos de actualización de firmware en caliente (OFA).
- Más de un grupo de colas y un vector.
- Bienestar del anfitrión y hora.
- Más de 1024 LUN (se rechaza).
- Abortar una orden suelta.
