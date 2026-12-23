#import "HealthBridge.h"

NSString *HXException(void (^operation)(void)) {
    @try { operation(); return nil; }
    @catch (NSException *exception) { return exception.reason ?: exception.name; }
}

HKSample *HXDocument(NSData *data, NSDate *start, NSDate *end, NSDictionary *metadata, NSError **error) {
    return [HKCDADocumentSample CDADocumentSampleWithData:data startDate:start endDate:end metadata:metadata validationError:error];
}

// HKWorkoutBuilder finishes directly in the store. A standalone HKWorkout can
// use the same atomic HKHealthStore.save and sync identity as the other samples.
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
HKWorkout *HXWorkout(HKWorkoutActivityType activity, NSDate *start, NSDate *end, HKQuantity *energy, HKQuantity *distance, NSDictionary *metadata) {
    return [HKWorkout workoutWithActivityType:activity startDate:start endDate:end duration:[end timeIntervalSinceDate:start] totalEnergyBurned:energy totalDistance:distance device:nil metadata:metadata];
}
#pragma clang diagnostic pop
